# Repository agent instructions

Cinnabar is a Rust Bedrock client with a Go core, written as original code. When a change does target Bedrock behavior, use identified behavior references rather than memory or Java Edition assumptions. Label provisional approximations as incomplete in `plan.md`; they do not close a parity gate. Preserve accurate license notices and attribution.

## Maintainer setup

Before starting agent-assisted work, maintainers must clone [cinnabar-internal](https://github.com/cinnabar-mc/cinnabar-internal#developer-setup) separately and follow its Developer setup for this Cinnabar clone. Read its `AGENTS.md` and `projects/cinnabar/AGENTS.md` alongside this file. The setup installs local agent instructions and publication checks; review hook trust, then restart agent sessions. Register each new clone; linked worktrees share its Git guards.

Keep internal notes and agent reports in the private checkout. Public implementation, tests, and contributor documentation belong here. Contributors without private access can build, test, and contribute using the public instructions below.

| Read | When |
| --- | --- |
| [Build workflow](docs/agents/multi-agent-workflow.md) | Worktrees, build limits, and verification |
| [Vanilla comparison](docs/agents/live-testing.md#vanilla-comparison) | Every new or changed behavior with a Bedrock counterpart |
| [Live testing](docs/agents/live-testing.md) | Rendered frames, profiling, and acceptance gates |
| [Client MCP](docs/agents/client-mcp.md) | Scripted client input and recordings |

## Behavior and architecture

- Choose algorithms, CPU/GPU work, data layout, and caching for the best measured performance. Parity constrains observable behavior, not implementation. Attribute every hitch caused by our code, including during joins and chunk loading. CI checks deterministic work; hardware captures check the frame, streaming, and join budgets in the live-testing guide.
- Render server-restylable in-game screens with JSON-UI and client-owned out-of-game screens with OreUI. The built-in Java-look HUD pack sits below server packs. Bedrock player animations are the default, with Java Edition 1.7 animations as a Video-settings option; Java capes remain an accepted default; the open font, default Bedrock 1.12 combat visuals and Java Edition nametag rendering are also accepted deviations. Shipped art is original; game assets load at runtime from each install's fetched pack.
- Follow `tools/architecture/policy.toml` for crate boundaries, owned types, and dependency directions. Register new crates and edges. Keep domain crates Bevy-free and put logic in the lowest crate that owns its data. Refactors preserve behavior and tests, without temporary facades or re-export shims. Split production files by cohesive owner before the 1,000-line limit.
- Keep shared values in one constant, manifest, or generated file, including versions, hosts, carrier names, sizes, and `launcher::PRODUCT_NAME`. Consumers and tests must read that source instead of repeating literals.
- Never keep a hand-maintained list, mapping, table or duplicated value that can go stale silently; derive it from its source, or check it with a compile-time assertion, test or architecture-gate rule so a missed update fails CI.
- The mod API exposes generic capabilities only: raw observations such as player state and item facts, input, drawing primitives, settings storage and narrowly scoped requests, each gated by a grant in `ModGrants`. Finished features such as HUD modules, row formatting, layout editors, previews and click policies belong in first-party mods built on those primitives, never in the host, WIT or guest payload schemas. Add a capability only when a first-party feature needs it, and expose only the data that feature requires.
- Shape each capability for every mod, not for the feature that prompted it. A function named after one feature, a single-owner policy slot, a settings record mirroring one module's options, or a narrow query that duplicates a broader read signals feature policy: extend the general list, enum, rule or read instead, and let the mod choose which actors, elements or items it applies to. When an audit finds feature code or duplicate reads in the host, move the policy into the first-party mod, then remove the host side.
- Mods own their appearance. The host provides no finished widgets, icons, artwork, palettes or preset styles for mods. It provides drawing primitives (JSON-UI, vector paths, meshes, materials, package assets), native text editing and hit-testing. For mod surfaces, every visual parameter or timing the host would otherwise hard-code, such as a control's interaction states, sizes, minimums or easing, is a bounded mod-supplied property with today's value as its default. Restrict extensions that vanilla JSON-UI lacks to mod surfaces, so server and resource-pack content keeps vanilla behavior.
- Expose input as raw physical state and the player's own bindings, never as resolved game actions. Mods read which keys and buttons are held or pressed and which ones the player bound to each action, and work out themselves whether, for example, attack or jump is held. Do not add fields such as `attack-held` or `jump-held`. The host may still enforce its own gates on mod requests, such as an attack pulse requiring the physical attack control, without reporting the resolved state to mods.
- Grants are few and broad. Each authorizes a general area of authority, such as local player observation (`player_state`), camera control, input, audio or world observation. Gate a new capability on the existing grant for its area; add a grant only for a genuinely new kind of authority, never for one function, one feature or one cheat. Feature policy belongs in mods. Document explicit mod-requested local overrides and their bounds separately.
- Let mods decide host events through optional `handle-<event>` exports, never through imports a mod must renew every frame. A handler receives a context record holding the event's facts and its changeable values, plus `cancelled` when the event is cancellable, and returns it. The host applies only the changeable values, after validating them. Handlers run in load order, each receiving the previous handler's changes; cancellation is sticky. They cannot call host imports and get bounded per-call fuel within a shared allowance. Traps and invalid values quarantine the component and keep the context it received. Give each handler its own composable world. Continuous presentation, such as view tilt or a time override, and one-shot requests, such as pulses, stay imports.
- Use Rust for client behavior, updaters, packaging, and shared product policy. Go may own integrations with Go libraries such as Gophertunnel, go-raknet, go-xsapi and Dragonfly, their process-local support, and small standalone tools or test helpers where that keeps dependencies and iteration cheaper. Shared policy gets one implementation, or one schema with generated bindings and cross-language conformance tests; never add IPC only to satisfy a language choice.
- Reject malformed framing. Skip, count, and log odd but well-formed server data without disconnecting. Match Bedrock's lenient chunk decoding, and tolerate unknown data the client does not use.
- Never impose stricter observable limits than version-matched Bedrock. Check admission, truncation, recursion, work and timeout limits against identified native behavior. Use deferred work, streaming or recoverable caches when an implementation budget would otherwise discard valid content. Unverified limits remain incomplete parity work.
- Everything a server can observe follows vanilla timing exactly: picks, hit and interaction positions, and every sent position use vanilla's tick order and remote-actor interpolation steps, even where rendering smooths further. Anticheats reconstruct a vanilla client's view, so earlier state reads as a hitbox or reach cheat. A regression test pins each such value. Client-only presentation is free to differ.
- Require valid, hash-checked atmosphere, entity, HUD, and JSON-UI carriers at startup. Fail from `main` with the path and `make assets` rebuild command. Missing world or font carriers may use their diagnostic textures or font; optional carriers degrade gracefully.

## Tests and documentation

Before marking new or changed Bedrock behavior complete, run the same scenario on the version-matched retail Bedrock client and Cinnabar. Compare deterministic packet bodies byte for byte and check packet order and timing separately. Report the evidence in the PR. Mark missing or inconclusive comparisons unverified in the PR and `plan.md`.

Reproduce bugs in the smallest owning crate and include a regression test that failed before each fix. Assert behavior, not source text, schedule names, wall-clock timing, or exact layout trees. Domain code takes `now` from its caller and only edge code reads the clock; tests never sleep, but wait with `test_time::eventually` (Rust) or `testwait`/`testing/synctest` (Go), which the architecture gate enforces. Tests requiring unavailable local carriers or fixtures skip with a named missing-fixture message, never `#[ignore]`.

CPU work must not regress silently. Hot paths, above all per-frame work a settled frame should skip, carry `instruction_budget_*` tests checked by [instruction budgets](docs/benchmarks.md#instruction-budgets); a performance PR adds or lowers the budget for what it speeds up, and a PR that raises one explains why.

Write short, clear documentation and comments. Give helpers documentation comments that explain their contract. Avoid comments that repeat signatures and process notes such as PR numbers or phase names. Keep `plan.md` and the architecture gate's completion ledger consistent with the implementation. Update the existing plan section when remaining work changes; distinguish implemented behavior, confirmed gaps and missing acceptance evidence. Keep detailed behavior with its code or existing reference docs, and do not append per-PR implementation diaries. Change history comes from PR titles and generated release notes linked in `CHANGELOG.md`.

## Branches and verification

`main` is the default and release branch. Normally open a PR into `main` after `cargo check --tests -p <touched-crate>`. When many agents work in parallel, they skip even that: they compile and test nothing, locally or on shared build hosts, run only formatters, and open the PR for GitHub CI to verify, leaving extra checks for when build capacity is idle. An agent that delegates work watches every delegated task with a completion notification, acts on each result as it lands (review, fix or merge), and never sits idle or waits to be asked while delegated work is pending. Every change reaches `main` through a PR whose final head passed review under the [delivery rules](#delivery-rules); only trivial changes such as docs, comments or formatting may skip the review or push directly. Merge on that review plus a gate against current `main`: the PR merged with `origin/main` passes workspace clippy over all targets (`-D warnings`, which also proves it compiles) and the architecture check. Tests don't gate merges: don't wait for full CI, which runs the test suites on `main`. A merge hold in the PR description or comments, such as "merge only when X", overrides a passed review and gate: leave the PR open until its condition is met. A red `main` is the top priority and is fixed forward within the hour, before more work lands on it. Do not repeat full-workspace checks, clippy, nextest, or `verify-affected` locally for PR work. Before an authorized direct push to `main` that changes executable code or build configuration, run `cargo run -p devtool --locked -- verify-affected --base origin/main` once. Changes limited to documentation, comments or formatting use the applicable text, publication and formatting checks without Rust builds.

CodeRabbit is advisory: don't wait for it or start a review round for it. Before merging, settle every comment it has already posted, including those only in review bodies: fix the valid ones and record why the others are rejected.

Keep reviews and landings parallel without a shared landing lock or reservation. Verify the reviewed PR head combined with current `origin/main`, and confirm `main` still matches the tested base immediately before merging. If it changed, prepare and verify a new integration candidate. Reuse successful gate results only for identical integration trees, commands, toolchains and relevant inputs. Investigate failures before retrying; repeat checks only when relevant inputs change or a run was incomplete. Do not refresh an otherwise mergeable PR branch solely because it is behind `main`; check its reviewed head combined with current `main` in the integration candidate. A commit pushed after the last review the delivery rules allow hands the PR back to the owner, unless `converge-pr` made and checked it. A merge of `main` doesn't count if `git show --remerge-diff --format= <merge>` prints nothing, no file changed on both sides, and it updates no dependencies.

Do not add Codex or Claude as commit co-authors, including `Co-authored-by` trailers in commits or squash-merge messages.

PR titles become the changelog: use an imperative summary without a `type:` prefix or issue numbers. Apply exactly one label: `new`, `fix`, `performance`, or `internal`. Check the label assigned by `pr-label.yml`. Merge by squash with the final title and body followed by the contributor trailers. Keep branch commits descriptive. Report pushed, committed, tested but uncommitted, and in-progress work accurately.

For every PR you merge, include one `Co-authored-by: Name <email>` trailer per human contributor in the squash commit. This includes maintainers who commit changes to someone else's PR under their own identities, including agent-assisted commits.

1. Collect contributors from the PR author, every PR commit's author, and existing co-author trailers. Deduplicate aliases for the same person and use each contributor's established public commit email or GitHub-provided noreply address.
2. Append the trailers after a blank line and verify them against the contributor list before submitting the squash message. Use an explicit commit message when the merge tool would omit or duplicate trailers.
3. Read back the resulting squash commit and report any missing or duplicate credit.

## Worktrees, captures, and payloads

Use one worktree per concurrent change; each gets its own Cargo `build-dir` outside the checkout (`.cargo/config.toml`) and its own `target` for final artifacts. Bound concurrent builds to the machine: use the build limiter your setup provides, never holding one build lock while waiting for another; without one, set per-build parallelism to fit available CPU and memory. Stop only processes you started, by PID; never use pattern-based kills. Remove a worktree's target directory after integration.

Every PR that changes visible output attaches before/after screenshots with `gh pr create --attach` (or `gh pr edit --attach`) and a short "How to see it" note: where in the game and which setting or action shows it. Render isolated UI states offline with `cargo run -p ui-snapshot -- --state <name> --out <png>`, which agents may build even when they otherwise build nothing; use a headless client MCP session for in-world changes. When captures or carrier-backed tests need missing `.local/` carriers, run `make assets` first; agents are authorized to accept the Minecraft EULA it prompts for, so never skip screenshots or such tests for missing carriers. Keep real account details and server addresses out of captures. Do not commit game assets, BDS binaries, credentials, recordings, traces, or `.local/` carriers. Delete raw captures and traces after the PR is open.

Cinnabar's Gophertunnel integration uses `HashimTheArab/gophertunnel:lunar`. Pin the module to a commit there, land changes through PRs into `lunar`, and do not push to `lunar` unless explicitly asked. wgpu patches live on `cinnabar-mc/wgpu`'s `cinnabar-v<major>` branch: merge fixes there before `Cargo.toml` pins them; CI rejects a pin that isn't on it.

## Cosmetic asset ownership

The private `cinnabar-mc/cinnabar-cosmetics` repository owns cosmetic and emote
authoring projects, exports, production catalog assets and export/catalog checks.
Keep new geometry, texture, animation and embedded preview assets out of public
repositories. The API owns delivery and database entitlements; account ownership
belongs in its database rather than code or catalog allowlists. The client owns
download, validation, caching, rendering and small stable regression fixtures.
Do not copy new catalog items into the client for tests. Use the external-catalog
compatibility check documented in `crates/render-model/src/hats/README.md` when
validating the complete private catalog.

## Delivery rules

For these rules, a risky change touches network protocol or server-observable timing, authentication, the mod API or its grants, persisted or carrier formats, the updater, threading or GPU resource lifetimes, or a fork's exported API. The rules above on tests, review and merging apply where they say more.

- The `gate` passed to `converge-pr` is `cargo check --tests -p <touched-crate>` for Rust and `go vet ./...` in the touched module for Go (with `GOWORK=off` if `go.work` leaves it out), run through your setup's build limiter or remote host. Parallel agents that build nothing, and changes to neither language, pass `git diff --check origin/main...HEAD`. The workspace gate runs once, at merge.
- Leave out the "Built by" line, overriding the block's last rule. The squash message uses the PR body and the human contributor trailers described above.
- Contributors need no plugin. A maintainer runs the review on their PR.

The block is a copy from [agent-workflows](https://github.com/HashimTheArab/agent-workflows). Edit the rules there, not here: `.github/workflows/agents-block-sync.yml` copies them daily and merges its own PR without a review. To hold an update, disable that workflow; the next run replaces an unmerged PR.

<!-- agents-block:start -->
<!-- source: agent-workflows ccd7718 sha256:26479044c7890665d4166dd022872c94a2e4b778b077bee1e78f4cccc4c0c65b -->
- Investigate solo and read-only. For code PRs, run `converge-pr` before readiness or merge. Use Claude Code’s native workflow or pipe JSON to the installed command or Codex launcher in `delivery-loop`. Name it in delegated briefs. Follow stricter repo gates. Check access first and leave the PR open if unavailable.
- Only the owner can skip review. Quote that instruction in the PR body. A changed head needs fresh evidence. After interruption, verify local and remote state before repeating writes. Resume in the same checkout with the same inputs or report the last checked commit and open findings.
- Before coding, find the component that owns the data across repos. Keep one independently shippable behavior per PR. Write up to five verifiable outcomes without prescribing implementation. Only the owner settles product decisions. Get explicit owner authorization for merges, force-pushes, deploys and spending. Decide and report the rest. A size budget is optional and never gates delivery.
- Keep new behavior out of a PR under review unless the owner changes its scope. Track unrelated work separately.
- For risky changes, including copying, re-deriving or re-rendering data another component serves or adding a heavy runtime dependency, get two independent designs across the workspace. Choose the smaller one meeting the outcomes. Record ownership, lifetime, failure and rollout in a design note.
- For a fix, show the regression test failing on the old code. Delete what the change replaces.
- Give every role the current outcomes separately from builder notes. Verify each outcome on the draft and proposed fixes. Never weaken checks or undo requested behavior to satisfy review. Change test expectations only when the request warrants it.
- Run one independent review. Add a second opinion for `deep: true` or unresolved prior correctness risks. Size or simplification advice alone never warrants a rewrite. Give concrete findings one fix pass. Independently verify fixes locally before pushing.
- Require a realistic trigger and material effect. Cover all public API uses the contract permits. Open P0, P1 or correctness risks at any severity block readiness and merge. Report the assumption and consequence. P2 fixes add no state, timers, flags or layers. Revert fixes that cause new findings.
- Read advisory bots once on the final head. Judge all open findings, note missing results and never wait for bots or start another round for them. Post replies only with authorization.
- Require green mandatory checks and, where used, Review record on the current head before readiness or merge. Only review tooling writes a clean SHA. Only the owner writes `owner-accepted`. Before handoff or any approval or review request, send **Independent reviewer status** in chat (reviewers, fallback, SHA, counts, fixes and verifiers, required CI and Review record). Include the **Finding / Status / Was it right?** table even if empty. Cover prior risks, repeats and bots with verdicts and evidence. Ask questions last. Finish required device checks before release.
- End the PR body with a `Built by` line naming every builder’s agent and model.
<!-- agents-block:end -->
