# Vendored: Microsoft Intelligent Terminal, `tools/wta`

This directory holds part of [microsoft/intelligent-terminal](https://github.com/microsoft/intelligent-terminal),
copied under its MIT licence (`LICENSE` here is upstream's, unchanged).

| | |
|---|---|
| Upstream commit | `0fe42594d656bc1419d3742fcad1d43b59115015` (2026-11-20, `main`, just after tag `v0.3.3213`) |
| Copied | `tools/wta/` (the Rust agent orchestrator, "WTA") and `dep/telemetry/ProjectTelemetry.h` (its `build.rs` reads it) |
| Layout | Paths are upstream's, so upstream diffs and patches apply from this directory unchanged |
| Copyright | Copyright (c) Microsoft Corporation. All rights reserved. |

## How it is kept

- The import commit is upstream's files exactly as they are at that commit. Every change made for
  Linux is a later commit, so `git log -- vendor/intelligent-terminal` is the list of local changes
  and `git diff <import commit> -- vendor/intelligent-terminal` is the whole local patch.
- It is **not** a member of the smarterterm Cargo workspace (`exclude = ["vendor"]` in the root
  `Cargo.toml`): it has its own `Cargo.lock`, and its test suite is large. Build and test it from
  `vendor/intelligent-terminal/tools/wta`.
- Re-syncing with upstream: export `tools/wta` and `dep/telemetry` at the new commit over this
  directory on a branch based on the import commit, then merge. Sync at chosen tags, not
  continuously; upstream changes this crate by tens of thousands of lines a month.

Why it is here, and what was measured before deciding: `docs/research/spike-b-wta-on-linux.md`.
