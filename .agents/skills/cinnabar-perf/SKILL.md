---
name: cinnabar-perf
description: >-
  Performance optimization and benchmarking workflow for Cinnabar.
  Use this skill whenever working on performance, profiling, benchmarking,
  or optimizing hot paths.
---

# Cinnabar Performance Workflow

Follow these rules whenever working on performance:

1. **Cargo Builds & Commands**: Always pass `-j 3` to Cargo and scope commands to a single crate (`-p <crate>`). Never run full workspace builds.
2. **Pre-Change & Benchmarking**: Read `AGENTS.md` and `docs/benchmarks.md` before changing hot paths, and use Criterion baselines (`--save-baseline`) when benchmarking.
3. **Target Bottlenecks**: Prioritize bottlenecks that hurt 4-core CPUs and integrated GPUs (Intel HD 630):
   - Per-frame allocations
   - Redundant GPU uploads
   - Unnecessary draw calls
4. **Communication**: Always explain what changed and why in 4 simple bullet points for a beginner.
