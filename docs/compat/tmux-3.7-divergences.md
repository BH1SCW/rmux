# RMUX intentional divergences from tmux 3.7b

This ledger is the only allowlist source for intentional RMUX 0.9.0
compatibility divergences from the pinned product oracle, `tmux 3.7b`.

Each entry must include:

- Product reason for diverging from tmux 3.7b.
- Regression test or fixture that locks the RMUX behavior.
- Confirmation that RMUX does not advertise unsupported tmux behavior in
  command inventory, help text, parser, source-file handling, hooks, bindings,
  or docs.

Unlisted divergences found by differential tests are bugs or backlog findings,
not accepted behavior.

## Oracle decisions

### C-D1: tmux 3.7b is the sole blocking oracle

RMUX 0.9.0 accepts `tmux 3.7b` as the only blocking product oracle. tmux 3.4,
3.6, and 3.6a may be used as historical context, but they are not acceptance
criteria for 0.9.0.

Test/fixture: `tests/reference/tmux_compat/frozen_reference.yaml` and
`tests/common/tmux_compat.rs` require version `tmux 3.7b`.

Inventory impact: none. This is an oracle policy, not a product divergence.

### C-D2: oracle repins are explicit

The 0.9.0 oracle is pinned to upstream tag `3.7b`, commit
`e802909de06012a4df6209d55e86487c56223163`, and source tarball SHA-256
`87f2e99e3b685973f2ca002ffd6ed7e51a5744f7009daae5a15670b6d532db96`.
Any future tmux 3.7 patch release requires an explicit YAML/script fixture
update and fixture regeneration.

Test/fixture: `scripts/oracle/build-tmux37.sh` verifies the tarball SHA and
writes a `tmux.reference` sidecar; `FrozenTmuxBinary` verifies the source SHA,
tarball SHA, version, and binary SHA/sidecar before running oracle tests.

Inventory impact: none. This is a release process rule.

### C-D10: binary output wins over documentation

When tmux documentation and the pinned `tmux 3.7b` binary disagree, RMUX 0.9.0
uses the binary behavior as the oracle. The fixture that records the behavior
must include a short note about the documentation mismatch.

Test/fixture: future oracle fixtures must cite the exact `tmux 3.7b` command,
stdout, stderr, and exit status they encode.

Inventory impact: no feature may be advertised from documentation alone unless
the binary behavior is implemented or explicitly absent from RMUX inventory.

## Deferred decisions

### C-D32: floating panes and new-pane remain deferred

tmux 3.7b advertises floating-pane and `new-pane` surfaces that RMUX 0.9.0 does
not implement in Lot 5. These remain backlog items until parser, command
inventory, runtime behavior, and differential fixtures can move together.

Test/fixture: Lot 5 parser and inventory gates cover only the newly accepted
command flags added in this lot; floating-pane and `new-pane` acceptance must
not be inferred from this ledger entry.

Inventory impact: RMUX must not advertise floating-pane or `new-pane` support
until implementation and oracle-backed tests land in a future scoped lot.

### C-D33: scrollbar rendering is deferred

Lot 5 accepts tmux parser compatibility for flags such as `copy-mode -S`, but
terminal scrollbar rendering and interactive scrollbar behavior remain outside
this lot.

Test/fixture: `src/cli_args_tests/pane_io.rs` covers parser acceptance only.

Inventory impact: command signatures may accept the tmux flag for compatibility,
but UI/runtime scrollbar behavior must stay unadvertised until implemented and
tested in its own scoped change.

### C-D34: copy-mode line-number gutters are deferred

tmux 3.7b exposes `copy-mode-line-numbers`,
`copy-mode-line-number-style`, and `copy-mode-current-line-number-style`.
RMUX 0.9.0 Lot 6 registers these options with tmux 3.7b defaults so existing
configuration files and `show-options` output do not fail, but the copy-mode
screen renderer does not yet draw line-number gutters for non-`off` values.

Test/fixture: `crates/rmux-core/src/options/tests/registry_metadata.rs`
locks the accepted option names and tmux 3.7b default values. Rendering tests
in Lot 6 continue to cover the default `off` behavior only.

Inventory impact: RMUX may list these options as accepted options for config
compatibility, but user-facing docs and help must not claim line-number gutter
rendering until the copy-mode renderer accepts window options and has
oracle-backed render tests.
