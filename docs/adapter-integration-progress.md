# External adapter integration progress

Last updated: 2026-07-15

| Goal | Status | Evidence / decision |
| --- | --- | --- |
| R-001 capability baseline | Complete and merged | Implementation commit `9114299d836b`, personal-fork PR #1; the Rust SDK is sufficient for conservative observe-only integration. |
| R-002 protocol/API gaps | Not triggered | Daemon identity, arbitrary cursor, typed terminal reason and unified lifecycle stream remain candidates only if A-002 proves a general need. |
| R-003 versioned SDK declaration | Complete and merged | `rmux-sdk 0.8.1`, contract version 1, implementation commit `453554633ca2`, personal-fork merge `f9861cac31eb`; strict JSON validation, package gate and isolated consumer are present. |
| R-004 guarded pane input | Complete on a personal-fork branch | Branch `codex/r-004-guarded-pane-input`, final commit `8db74827cd5f`; adds one capability-gated text-plus-Enter request with generation and revision guards. It has not been submitted upstream. |
| A-001 adapter mocks | Complete downstream | The independent adapter repository pins the R-001 capability semantics. |
| A-002 real observe-only adapter | Complete and merged downstream | Adapter `main` commit `56017857c10c`; consumes R-003 and passes macOS CI plus real two-daemon acceptance. |
| A-005 Codex safe wake | Implemented downstream; real demo pending | Adapter commit `c03856a8f721` pins R-004 `8db74827cd5f`; 130 regressions and independent re-review pass. It is not yet merged or released. |

## A-002 dependency

Until `rmux-sdk 0.8.1` is published, pin the fork implementation commit:

```toml
[dependencies]
rmux-sdk = { git = "https://github.com/BH1SCW/rmux.git", rev = "f9861cac31eb", version = "0.8.1", default-features = false }
```

After a separately approved crates.io publication, use:

```toml
rmux-sdk = { version = "=0.8.1", default-features = false }
```

A-002 starts at `sdk_capability_contract()` and validates contract version 1.
It then probes/connects through `Rmux`, negotiates daemon runtime capabilities,
ensures the named session, locates a pane by stable in-process `PaneId`, reads
`info()` and `snapshot()`, and opens a sequenced raw output stream. On lag it
marks history degraded and refreshes state. On transport failure it creates a
new adapter connection epoch and discards every old RMUX handle and identity.

A-002 must not call `send_text`, `send_key`, or broadcast input. It must not
claim exact reconnect recovery, a daemon-instance identity, a typed terminal
reason, or a unified lifecycle stream.

## R-004 / A-005 safe-input boundary

R-004 does not widen A-002's observe-only contract. It adds the independent
runtime capability `sdk.pane.input.guarded`. The public SDK request carries a
stable `PaneId`, expected pane generation, expected snapshot revision, and no
more than 512 bytes of control-free literal text. Under one controlled critical
section, the daemon resolves the pane again, checks generation and revision,
then writes literal text and encoded Enter as one bounded PTY write. A typed
generation or revision mismatch guarantees zero input.

Adapter A-005 uses only this method and only for one compiled native-inbox
prompt. Message bodies, metadata, commands, and third-party input cannot enter
the PTY. Unconditional `send_text`, `send_key`, and broadcast remain unsupported
by Adapter policy. A failed PTY `write_all` can still be a partial write, so the
Adapter persists `outcome-unknown` and never retries it automatically.

Current pin:

```toml
[dependencies]
rmux-sdk = { git = "https://github.com/BH1SCW/rmux.git", rev = "8db74827cd5f", version = "0.8.1", default-features = false }
```

R-004 passes targeted proto typed-error, daemon mismatch zero-input, SDK
live-daemon guarded-input tests, and relevant workspace Clippy. The next gate is
an Adapter safe-wake demonstration against a real detached Codex pane using an
RMUX daemon built from this revision.
