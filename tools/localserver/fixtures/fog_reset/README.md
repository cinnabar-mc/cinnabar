# Fog reset

Run from `tools/localserver` with a fresh evidence directory outside Git. Keep stdin open
until the last checkpoint, then send `stop`. Use a new capture path on each run.

```sh
GOWORK=off go run . -dir "$EVIDENCE/world" -addr 127.0.0.1:19132 \
  -fog-reset -parity-capture "$EVIDENCE/session.cnbrcap"
```

Join with one client and accept the required pack. The fixture runs automatically in
survival or adventure. Both dimensions use the same fixed camera and neutral panels
at depths 4, 16 and 32. The two 16×16 PNGs in
`tools/localserver/fixtures/fog_reset/pack/textures/` are original solid grey fills.

Watch stderr for `fog_reset` checkpoints. Allow the scene to settle within each
60-input window before sampling the panel centres.

| Checkpoint | Server action |
| --- | --- |
| `baseline` | Set camera and enable immediate respawn |
| `red` | Send the one-entry `test:red` stack |
| `nether` | Restore the camera after the dimension acknowledgement |
| `respawned` | Restore it after a death and acknowledged respawn in the Nether |
| `cleared` | Send an empty fog stack |
| `reapplied` | Send `test:red` again and hold |

No fog packet accompanies either transition. Compare each checkpoint on two retail
runs and one Cinnabar run. If a transition stalls or the panels are missing, the
comparison is incomplete.

`-parity-capture` also works independently. It records the first accepted session after
login and pack negotiation, with uncached terrain. Keep captures private. Reject gaps
and truncation for comparisons. For [offline replay](../../../bedrock-replay/README.md),
pass a ZIP of the contents of [pack](pack) as `-resource-pack`, with `manifest.json`
at the archive root.
