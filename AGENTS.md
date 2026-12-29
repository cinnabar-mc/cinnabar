# Repository agent instructions

Cinnabar is a Rust Bedrock client with a Go core, written as original code. Base Bedrock behavior on identified references, never memory or Java Edition assumptions. Record provisional approximations as `[[gap]]` entries in the owning `docs/evidence/gates/<domain>.toml`; they close no parity gate. Preserve accurate license notices and attribution.

## Maintainer setup

Before agent work, maintainers clone [cinnabar-internal](https://github.com/cinnabar-mc/cinnabar-internal#developer-setup) separately, follow its Developer setup for each new Cinnabar clone (linked worktrees share its Git guards), review hook trust and restart agent sessions. Read its `AGENTS.md` and `projects/cinnabar/AGENTS.md` alongside this file.

Internal notes and agent reports stay in the private checkout; implementation, tests and contributor docs belong here. Contributors need no private access.

| Read | When |
| --- | --- |
| [Build workflow](docs/agents/multi-agent-workflow.md) | Worktrees, build limits, verification |
| [Vanilla comparison](docs/agents/live-testing.md#vanilla-comparison) | Every new or changed behavior with a Bedrock counterpart |
| [Live testing](docs/agents/live-testing.md) | Rendered frames, profiling, acceptance gates |
| [Client MCP](docs/agents/client-mcp.md) | Scripted client input and recordings |

## Behavior and architecture

- Include [performance evidence](docs/agents/live-testing.md#performance-review) in review outcomes for hot-path caches, caps, fast paths and shaders.
- Choose algorithms, CPU/GPU work, data layout and caching for the best measured performance; parity constrains observable behavior, not implementation. Attribute every hitch our code causes, including during joins and chunk loading. Hardware captures check the live-testing guide's frame, streaming and join budgets; CI checks deterministic work.
- Render server-restylable in-game screens with JSON-UI and client-owned out-of-game screens with OreUI. The built-in Java-look HUD pack sits below server packs. Accepted deviations: Java capes, Java nametag rendering, the open font, Arabic shaping and right-to-left order in game text, an eight-slot emote wheel with its own picker, default Bedrock 1.12 combat visuals, and Java 1.7 player animations as a Video option (default: Bedrock). Shipped art is original; game assets load at runtime from each install's fetched pack.
- Follow `tools/architecture/policy.toml` for crate boundaries, owned types and dependencies, and register new crates and edges there. Keep domain crates Bevy-free and logic in the lowest crate that owns its data. Refactors preserve behavior and tests, without temporary facades or re-export shims. Split production files by cohesive owner before the 1,000-line limit, and Rust test files before 1,200 (PowerShell files stay under 800); only `tests.rs`, `*_tests.rs` and files under `tests/` get the test limit.
- Keep each shared value, list, mapping or table in one constant, manifest or generated file that consumers and tests read, including versions, hosts, carrier names, sizes and `launcher::PRODUCT_NAME`. Never hand-maintain one, or a copy, that can go stale silently: derive it, or make a missed update fail CI through a compile-time assertion, test or architecture-gate rule.
- Use Rust for client behavior, updaters, packaging and shared product policy. Go may own integrations with Go libraries (Gophertunnel, go-nethernet, go-xsapi, Dragonfly), their process-local support, and small standalone tools or test helpers where that is cheaper. Shared policy gets one implementation, or one schema with generated bindings and cross-language conformance tests; never add IPC only to satisfy a language choice.
- Reject malformed framing. Skip, count and log odd but well-formed server data without disconnecting. Match Bedrock's lenient chunk decoding, and tolerate unknown data the client does not use.
- Never impose stricter observable limits than version-matched Bedrock. Check admission, truncation, recursion, work and timeout limits against identified native behavior; unverified limits are incomplete parity work. Where an implementation budget would discard valid content, use deferred work, streaming or recoverable caches.
- Everything a server can observe follows vanilla timing exactly: picks, hit and interaction positions, and every sent position use vanilla's tick order and remote-actor interpolation steps, even where rendering smooths further, because anticheats read earlier state as a hitbox or reach cheat. Pin each such value with a regression test. Client-only presentation may differ.
- Require valid, hash-checked atmosphere, entity, HUD and JSON-UI carriers at startup; fail from `main` with the path and `make assets` rebuild command. Missing world or font carriers may use their diagnostic textures or font; optional carriers degrade gracefully.

### Mod API

- The host exposes only generic capabilities: raw observations (player state, item facts), input, drawing primitives, settings storage and narrowly scoped requests, each gated by a grant in `ModGrants`. Finished features (HUD modules, row formatting, layout editors, previews, click policies) belong in first-party mods, never in the host, WIT or guest payload schemas. Add a capability only when a first-party feature needs it, exposing only the data it requires.
- Shape capabilities for every mod: extend the general list, enum, rule or read, and let the mod choose the actors, elements or items. Functions named after one feature, single-owner policy slots, settings records mirroring one module's options and narrow duplicates of a broader read are feature policy: move any in the host to the first-party mod, then remove the host side.
- Mods own their appearance. The host provides drawing primitives (JSON-UI, vector paths, meshes, materials, package assets), native text editing and hit-testing, but no finished widgets, icons, artwork, palettes or preset styles. On mod surfaces, any visual parameter or timing the host would hard-code (interaction states, sizes, minimums, easing) is a bounded mod-supplied property defaulting to today's value. Extensions vanilla JSON-UI lacks work only on mod surfaces, so server and resource packs keep vanilla behavior.
- Expose input as raw physical state and the player's own bindings, never as resolved actions such as `attack-held` or `jump-held`; mods resolve those. The host may gate requests, such as an attack pulse requiring the physical attack control, without reporting the resolved state.
- Grants are few and broad, each covering an area of authority, such as local player observation (`player_state`), camera control, input, audio or world observation. Gate a new capability on its area's grant; add one only for a genuinely new kind of authority, never for one function, feature or cheat. Document explicit mod-requested local overrides and their bounds separately.
- Mods decide host events through optional `handle-<event>` exports, never imports renewed every frame. A handler receives and returns a context record of the event's facts and changeable values, plus `cancelled` when cancellable; the host validates and applies only the changeable values. Handlers run in load order on the previous one's changes; cancellation is sticky. They cannot call host imports and get bounded per-call fuel within a shared allowance. Traps and invalid values quarantine the component and keep the context it received. Give each handler its own composable world. Continuous presentation (view tilt, time override) and one-shot requests (pulses) stay imports.

## Tests and documentation

Before marking new or changed Bedrock behavior complete, run the same scenario on the version-matched retail client and Cinnabar. Compare deterministic packet bodies byte for byte, and packet order and timing separately. Report the evidence in the PR; mark missing or inconclusive comparisons unverified there and as `unverified` gaps in the domain ledger.

Reproduce bugs, with their regression test, in the smallest owning crate. Assert behavior, not source text, schedule names, wall-clock timing or exact layout trees. Domain code takes `now` from its caller; only edge code reads the clock. Tests never sleep: wait with `test_time::eventually` (Rust) or `testwait`/`testing/synctest` (Go). Tests missing local carriers or fixtures skip with a named missing-fixture message, never `#[ignore]`.

Write short, clear docs and comments. Give helpers doc comments that explain their contract. No comment repeats a signature or carries process notes such as PR numbers or phase names. Keep the domain ledgers (`docs/evidence/gates/<domain>.toml`) consistent with the implementation: a PR adds a one-sentence `[[gap]]` for each defect, approximation or missing acceptance it leaves and deletes those it closes, never appending a PR diary; details live with the code or reference docs. Edit `docs/roadmap.md`, which defines the fields, only when priorities, phases or release scope change. The architecture gate validates the ledgers and caps this file and the roadmap: shorten text, never raise a cap. Change history comes from PR titles and the release notes linked in `CHANGELOG.md`.

## Branches and verification

`main` is the default and release branch; PRs normally target it.

- **Before a PR:** run `cargo check --tests -p <touched-crate>`, not full-workspace checks, clippy, nextest or `verify-affected`. Many agents working in parallel compile and test nothing, locally or on shared build hosts: they run only formatters and let GitHub CI verify the PR. Extra checks wait for idle build capacity. Docs, comment and formatting changes need only the text, publication and formatting checks.
- **Delegated work:** watch every task with a completion notification and act on each result as it lands (review, fix, or merge when authorized), without idling or waiting to be asked.
- **Review:** every change reaches `main` through a PR whose final head passed review under the [delivery rules](#delivery-rules). Only trivial docs, comment or formatting changes may skip review or be pushed directly. Any other direct push needs the owner's authorization and, for executable code or build configuration, one prior `cargo run -p devtool --locked -- verify-affected --base origin/main`.
- **Merge:** needs that review, the gate below and the owner's explicit authorization, given directly or in the task brief; without it, leave the PR open and report its state. A hold in the PR description or comments, such as "merge only when X", overrides a passed review and gate until its condition is met.
- **Gate:** the reviewed head merged with a recent `origin/main` passes workspace clippy over all targets (`cargo gate-clippy`) and the architecture check. This is the mandatory check the delivery rules require here; tests run on `main` and don't gate merges, so don't wait for full CI. Once it passes, merge an authorized PR immediately while GitHub reports it cleanly mergeable; unrelated commits landing on `main` never require a new gate. Re-verify only if GitHub reports a conflict, or `main` has changed overlapping code or dependencies since the tested base. Investigate failures before retrying.
- **Parallel landings:** gate and land independent PRs in parallel, with no shared landing lock, reservation or serial queue. Don't refresh or rebase a mergeable PR branch solely because it is behind `main`.
- **Late commits:** a commit pushed after the last review the delivery rules allow hands the PR back to the owner, unless `converge-pr` made and checked it. A merge of `main` doesn't count if `git show --remerge-diff --format= <merge>` prints nothing, no file changed on both sides, and it updates no dependencies.
- **Red `main`:** the top priority; fix every break, including cross-PR ones, forward immediately: within minutes and before more work lands.
- **CodeRabbit:** an advisory bot; never start a review round for it. Before merging, fix every valid comment it has posted, including those only in review bodies, and record why others are rejected.
- **Titles and labels:** PR titles become the changelog: imperative, no `type:` prefix or issue numbers. Apply exactly one label: `new`, `fix`, `performance` or `internal`. Keep branch commits descriptive. Report pushed, committed, tested but uncommitted, and in-progress work accurately.
- **Squash and credit:** merge by squash with the final title and body, a blank line, then one `Co-authored-by: Name <email>` trailer per human contributor: the PR author, every commit's author (including maintainers' agent-assisted commits on others' PRs) and existing trailers. Deduplicate aliases and use each person's public commit email or GitHub noreply address. Never credit Codex or Claude, in branch commits or the squash. Check the trailers against that list before submitting, with an explicit message if the merge tool would omit or duplicate them, then read back the squash commit and report missing or duplicate credit.

## Worktrees, captures, and payloads

Use one worktree per concurrent change; each has its own Cargo `build-dir` (`.cargo/config.toml`) and `target`, removed after integration. Use your setup's build limiter, never holding one build lock while waiting for another; without one, fit build parallelism to available CPU and memory. Stop only processes you started, by PID, never by pattern.

Every PR that changes visible output attaches before/after screenshots with `gh pr create --attach` (or `gh pr edit --attach`) and a short "How to see it" note: where in the game, and which setting or action. Render isolated UI states offline with `cargo run -p ui-snapshot -- --state <name> --out <png>`, which agents may build even when they otherwise build nothing; use a headless client MCP session for in-world changes. Never skip captures or carrier-backed tests for missing `.local/` carriers: run `make assets`, whose Minecraft EULA prompt agents may accept.

Keep real account details and server addresses out of captures. Never commit game assets, BDS binaries, credentials, recordings, traces or `.local/` carriers. Delete raw captures and traces once the PR is open.

Gophertunnel comes from `HashimTheArab/gophertunnel:lunar`: pin a commit there, land changes through PRs into `lunar`, and never push to it unless explicitly asked. wgpu patches live on `cinnabar-mc/wgpu`'s `cinnabar-v<major>` branch: merge fixes there before `Cargo.toml` pins them; CI rejects other pins.

## Cosmetic asset ownership

The private `cinnabar-mc/cinnabar-cosmetics` repository owns cosmetic and emote projects, exports, production catalog assets and their checks. Keep new geometry, texture, animation and embedded preview assets out of public repositories, and never copy catalog items into the client for tests. The API owns delivery and database entitlements; account ownership belongs in its database, not code or catalog allowlists. The client owns download, validation, caching, rendering and small stable regression fixtures. Validate the full private catalog with the external-catalog check in `crates/render-model/src/hats/README.md`.

## Delivery rules

A risky change here touches network protocol or server-observable timing, authentication, the mod API or its grants, persisted or carrier formats, the updater, threading or GPU resource lifetimes, or a fork's exported API. The rules above on tests, review and merging apply where they say more.

- The `gate` passed to `converge-pr` is `cargo check --tests -p <touched-crate>` for Rust and `go vet ./...` in the touched module for Go (with `GOWORK=off` if `go.work` leaves it out), through your build limiter or remote host. Parallel agents that build nothing, and changes to neither language, pass `git diff --check origin/main...HEAD`. The workspace gate runs once, at merge.
- Leave out the "Built by" line, overriding the block's last rule.
- Contributors need no plugin; a maintainer runs the review on their PR.

The block is synced daily from [agent-workflows](https://github.com/HashimTheArab/agent-workflows) by `.github/workflows/agents-block-sync.yml`, which merges its own PR without a review and replaces an unmerged one. Edit the rules there, not here; disable the workflow to hold an update.

<!-- agents-block:start -->
<!-- source: agent-workflows 9479643 sha256:0ab9565a21fa6b0f1263aa45c529cb48c3d6c701c68f57295c91ee530924cbaf -->
- Investigate solo and read-only. For code PRs, run `converge-pr` before readiness or merge. Use Claude Code’s native workflow or pipe JSON to the installed command or Codex launcher in `delivery-loop`. Name it in delegated briefs. Follow stricter repo gates. Check access first and leave the PR open if unavailable.
- Only the owner can skip review. Quote that instruction in the PR body. A changed head needs fresh evidence. After interruption, verify local and remote state before repeating writes. Resume in the same checkout with the same inputs or report the last checked commit and open findings.
- Before coding, find the component that owns the data across repos. Keep one independently shippable behavior per PR. Write up to five verifiable outcomes without prescribing implementation. Only the owner settles product decisions. Get explicit owner authorization for merges, force-pushes, deploys and spending. Decide and report the rest. A size budget is optional and never gates delivery.
- Keep new behavior out of a PR under review or after `Clean head` unless the owner changes its scope. Track unrelated work separately.
- For risky changes, including copying, re-deriving or re-rendering data another component serves or adding a heavy runtime dependency, get two independent designs across the workspace. Choose the smaller one meeting the outcomes. Record ownership, lifetime, failure and rollout in a design note.
- For a fix, show the regression test failing on the old code. Delete what the change replaces.
- Give every role the current outcomes separately from builder notes. Verify each outcome on the draft and proposed fixes. Never weaken checks or undo requested behavior to satisfy review. Change test expectations only when the request warrants it.
- Run one independent review. If it hands back findings, fix them, push and rerun it, up to three rounds per PR, without asking the owner. Add a second opinion for `deep: true` or unresolved prior P0/P1 findings. Size or simplification advice alone never warrants a rewrite. Settle P0/P1 findings with up to two locally verified fix attempts before pushing.
- Require a realistic trigger and material effect. Cover all public API uses the contract permits. Open P0 and P1 findings block readiness and merge; P2/P3 findings are advisory follow-ups. Report the assumption and consequence. P2 fixes add no state, timers, flags or layers. Revert fixes that cause new findings.
- Read advisory bots once on the final head. Settle open findings (verifying fixes or arbitrating P0/P1 rejections), note missing results and never wait for bots. Post replies only with authorization.
- Require green mandatory checks and, where used, Review record on the current head before readiness or merge. Only review tooling writes a clean SHA. Only the owner writes `owner-accepted`. Before handoff or any approval or review request, send **Independent reviewer status** in chat (reviewers, fallback, SHA, counts, fixes and verifiers, required CI and Review record). Include the **Finding / Status / Was it right?** table even if empty. Cover prior risks, repeats and bots with verdicts and evidence. Ask questions last. Finish required device checks before release.
- End the PR body with a `Built by` line naming every builder’s agent and model.
<!-- agents-block:end -->
