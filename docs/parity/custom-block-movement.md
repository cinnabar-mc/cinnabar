# Custom block movement

Use the same server registry with a version-matched retail client and Cinnabar. Run with sequential and hashed runtime IDs, comparing positions, input packets and tick timing.

- Start falling, then sneak with each combination of `canClimb` and `canHoldPositionWhileSneaking`. Repeat across a permutation change.
- Waterlog a block east of a flowing cell. Its west face mask stops inbound water when bit 4 is set for water. A lava-only mask leaves that current unchanged.

The masks apply to directional flow queries. Liquid storage comes from the server. Containment and touch reactions require separate comparison.
