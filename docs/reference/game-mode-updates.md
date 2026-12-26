# Server-confirmed player game modes

`SetPlayerGameType` is the client’s request and `UpdatePlayerGameType` is the server’s confirmation.
We identify it by our generated `McpePacketName::UpdatePlayerGameTypePacket`
enum, not a copied numeric ID. The generated packet preserves a game type, signed actor
unique ID and unsigned player-input tick.

## Local identity and default mode

The vanilla client matches the `UpdatePlayerGameType` target against player-list **unique IDs**. A
matching local player gets its mode changed and its UI publisher notified. A
matching remote player follows the remote-actor setter instead. A runtime ID, zero
or `-1` is not a wildcard target. The legacy `SetPlayerGameType` handler already has an implicit local target.

Raw game type `5` resolves through the level's default game type. Setting it
retains that raw default binding while using the effective mode for the
mode-change work. Cinnabar reuses its existing player/default-mode reducer:
an explicit player mode is independent of later default changes, whereas a player
bound to the world default follows those changes. Unknown well-formed game types
remain counted, ignored data, not a disconnect.

## Cinnabar receive path

The raw world-packet admission list and normalized event decoder now accept
`UpdatePlayerGameType`. Its targeted UI event retains the unique ID and tick until
the ordered world stream admits it against the bootstrap local unique ID. Only
then is it converted to the existing local game-mode event. The committed UI path
updates the retained HUD and existing movement/inventory capability inputs. A
targeted event injected directly into the UI is ignored because that layer cannot
establish local-player identity.

Regressions exercise generated packet encoding through raw ingress, all supported
mode/default mappings, signed identity and full-width tick preservation, malformed
truncation, foreign/sentinel targets, FIFO fencing, and committed HUD/input authority.
The October 1 offline vanilla-BDS run changes survival to creative and back
without reconnecting. macOS/Metal Retina captures `2026-10-01_23.37.28.png`
and `23.48.14.png` show the creative catalog and survival crafting inventory;
the intervening HUD captures show hearts/hunger returning in survival. The
server console confirms each mode command. This closes the missing-packet
functional regression, not historical replay or full vanilla visual parity.

## Creative destruction is mode-driven (2026-10-04)

Starting and continuing block destruction select the creative route from the
player's creative check alone. That check reads only the game type: Creative, or world-default
resolving to Creative. It does not inspect the Instabuild ability.
Destroy progress passes **Flying** into the destroy context, and the progress
and speed calculations apply the speed, hardness, harvest and movement
penalties; neither selects instant destruction from Instabuild. Flying and
Instabuild are independent abilities.

Cinnabar previously let received Instabuild override `instant_break`, so survival
could take the creative mining route after a mode change despite the correct HUD.
The capability now follows the confirmed game mode only. Regressions cover
Survival with Instabuild enabled, Creative with it disabled, and a committed
Creative → Survival → Creative transition.

In the October 4 macOS/Metal scratch-BDS run, the console confirmed the local
player's Creative-to-Survival transition. The user tested the rebuilt client and
confirmed that breaking and dropped-item testing now work correctly. The
capability matrix and retained-evidence transition regressions also pass.

## Mode changes rewrite the mode-owned ability layers

A vanilla game-mode change rewrites the player's ability layers in place; the
server need not follow it with `UpdateAbilities`.
Every change first clears the whole spectator layer. Survival and Adventure
then define Flying, MayFly, Instabuild, Invulnerable and NoClip as false in the
base layer. Creative grants MayFly, Instabuild and Invulnerable there and clears
NoClip, leaving Flying as it was. Spectator defines its own layer instead. Higher
layers, such as command grants, keep outranking the base layer, and a later
`UpdateAbilities` replaces every layer again.

Cinnabar applies the same assignment to its retained ability layers when it
commits a mode. Before, it kept the last received layers, so a player who
joined in Survival could not fly after `/gamemode creative`, and one who joined
in Creative could still double-jump into flight after `/gamemode survival`.

## Adventure block permission

Before a destroy starts or a placement is predicted, the vanilla client runs its
block-permission check. In Adventure that check does not read the Build or Mine grant
first: with an empty hand it needs the PrivilegedBuilder ability, and while holding an
item it needs that item's CanDestroy (destroying) or CanPlaceOn (placing) list to name
the target block. Only then does the Mine or Build grant apply. Survival and Creative
use the grants alone. A server that grants Mine to Adventure players therefore does
not let a vanilla client start mining; Cinnabar previously did and sent destroy
actions the server could only explain as a different game mode.

List entries without a namespace name `minecraft:` blocks. A denied Adventure press
sends an attack swing. The input tick carries a zero-progress abort and a missed
swing flag. There is no standalone `DenyDestroyBlock` packet. The immutable-world
setting, border blocks and live server comparison remain outstanding.

## Allow and deny block authority

Allow and deny blocks govern their own cell and the whole column above it, and
nothing below. The highest marker at or below the edited cell decides; markers above
the cell, and markers in other columns, do not. Vanilla scans from the edited cell
itself down to the dimension's minimum Y; Cinnabar stops at the first unloaded cell,
so missing terrain below never applies a marker. Placement reads the destination
cell; destroying and requested breaks read the destroyed cell, so breaking a deny
block is refused by that block itself.

An allow marker waives Adventure's held-item rule for that cell but does not grant
Build or Mine, so a player without those grants still cannot edit. A deny marker
refuses the edit. Without a marker, the ordinary game-mode rule stands. Neither
marker affects item use, so doors, levers and containers still work above them.

Marker authority is the WorldBuilder ability, or the OperatorCommands ability while in
Creative. Both read through the ability layers; when no layer defines them, nobody has
them. Operator authority therefore follows the ability bit, not the permission level: a
Creative player whose custom permissions keep operator commands qualifies, and a Survival
operator does not. Both authorities bypass the Adventure rule and marker authority and can
edit the marker blocks themselves, while Build and Mine still decide their edit. Marker
hardness is -1; because the shared destroy carrier records them as breakable, Cinnabar
substitutes that hardness so a destroy the gate admits without marker authority makes no
progress.

Cinnabar applies this rule to predicted placement, local destroy prediction and
mod-requested breaks. Server-owned world changes, such as commands, pistons and
endermen, are not gated. Immutable-world off remains unmodeled: Cinnabar applies the
Adventure held-item rule whenever Adventure lacks Build or Mine, which matches the
immutable-world-on case. Border blocks and live acceptance remain incomplete.

## Incomplete historical replay

The vanilla client applies a tick-zero `UpdatePlayerGameType` immediately. With a nonzero tick and
an eligible replay timeline, it instead inserts a game-type replay entry at that tick and
suppresses the immediate setter; otherwise it applies immediately. Cinnabar now
decodes the tick, but applies accepted updates at receive FIFO commit rather than
replaying historical movement authority. That timing/replay branch remains a
separate incomplete parity gate; fixing the missing confirmation packet does not
close it.
