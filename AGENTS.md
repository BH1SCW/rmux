# RMUX Senior Engineering Rules

These rules are local Codex guidance for work on RMUX.

## Engineering Principles

- No God File: keep production files under 600 lines whenever practical; extract cohesive modules before files become dumping grounds.
- Single Responsibility Principle everywhere: parsing, runtime state, rendering, transport, OS bindings, and tests must stay in their own boundaries.
- Write senior Rust: use explicit types, typed errors, small modules, clear ownership, and well-named helpers. Avoid fragile string matching when a type or enum can model the behavior.
- No vibe code: understand and fix the root cause. Do not ship cosmetic patches, speculative changes, or broad rewrites that are not needed.
- Design simply: use patterns and abstractions only when they reduce real complexity. Avoid overengineering.
- Cross-platform discipline: never couple Unix/macOS behavior into shared code in a way that breaks Windows. Put OS-specific behavior behind the right crate/module boundary.
- Honest tmux compatibility: `list-commands`, help text, CLI parsing, source-file parsing, protocol, and runtime behavior must agree. Do not advertise unsupported flags or formats.
- Tests scale with risk: every bug fix needs regression coverage for the affected entry paths - enumerate them; the reproduction case alone is rarely enough for shared dispatch, parser, terminal, or daemon paths. Terminal/daemon/platform behavior needs real smoke or production-style probes.
- Release gates matter: fmt, clippy `-D warnings`, workspace tests, hygiene scripts, feature inventory, and platform smokes must be green before a release verdict.
- Keep history clean: commit only intentional tracked files. Keep ignored local tooling out of Git.
- No new docs by default: do not create documentation, evidence files, or ledger entries unless the user explicitly asks. Ad-hoc measurements go under the gitignored `.rmux-audit/`; summarize only the decision-relevant results in the final response or commit message.
- Preserve other agents' work: never revert or overwrite Mac/Linux/Windows changes unless explicitly asked. Merge deliberately and review conflicts.
- Security posture: prefer allowlists for imported/external config, avoid leaking secrets in logs/errors, and keep runtime network behavior explicit and scoped.

## tmux Compatibility Discipline

- Oracle before assertions: measure tmux 3.7b before writing any tmux-parity assertion or ledger entry; the assertion is written from the measured tmux output, never from RMUX's. Name divergence-locking tests `..._product_divergence`, not `..._matches_tmux`.
- Enumerate entry paths before touching shared code: dispatch, source-file, startup, queue rewrite, mouse, control-mode, SDK, CLI. A fix is not done unless each affected path is covered or knowingly out of scope.
- Measure the behavior matrix before a sequencing or dispatch change: input position, tty vs non-tty, follow-on commands. Every cell is measured on tmux before code moves.
- Compatibility verdicts require the oracle: fast gates skip `RMUX_REQUIRE_TMUX`. Run the oracle-backed suites or the full `scripts/release-review-gate.sh` before claiming parity.
- Divergences found by differential testing are fixed or reported, never silently shipped: give the user the measurement and let them decide whether it becomes a ledger entry. When a ledger entry is written, it cites tracked in-repo tests, never gitignored notes.
- Wire is frozen within a release line: never mutate existing DTO layouts inside a given `RMUX_WIRE_VERSION`. Report the divergence if a clean fix would require a bump.
- Report what you did not do: a multi-item mission ends with every requested item marked done - with evidence in the commit message or under `.rmux-audit/` - or not-done with a reason. A silently skipped item is a failed mission.

## Commit Identity

When committing RMUX work, use:

`Sidney Sissaoui <shideneyu@gmail.com>`

Do not add `Signed-off-by:` trailers to commits. Set the Git author/committer identity to the RMUX commit identity above instead.

## Review Posture

For reviews, lead with findings ordered by severity. If no blockers remain, say so clearly and list remaining risks or non-blocking debt separately.

## Local Fast Gates

- Prefer fast gates during iteration: `scripts/gate-unix-fast.sh --platform linux` or `scripts/gate-unix-fast.sh --platform macos` on Unix, `pwsh -NoProfile -File .\scripts\gate-windows-fast.ps1` on Windows. Add `--install-nextest` / `-InstallNextest` on first use.
- Run the full workspace or release gates before a release verdict or after broad shared-code changes.
- Fast gates skip the tmux oracle entirely: they prove build health, not compatibility. Any tmux-parity claim needs the oracle-backed suites on top.
- If a test binary is silent for more than 2-3 minutes, inspect it and report before waiting for a long local run.
