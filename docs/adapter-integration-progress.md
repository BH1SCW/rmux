# External adapter integration progress

Last updated: 2026-07-14

| Goal | Status | Evidence / decision |
| --- | --- | --- |
| R-001 capability baseline | Complete and merged | Implementation commit `9114299d836b`, personal-fork PR #1; the Rust SDK is sufficient for conservative observe-only integration. |
| R-002 protocol/API gaps | Not triggered | Daemon identity, arbitrary cursor, typed terminal reason and unified lifecycle stream remain candidates only if A-002 proves a general need. |
| R-003 versioned SDK declaration | Complete and merged | `rmux-sdk 0.8.1`, contract version 1, implementation commit `453554633ca2`, personal-fork merge `f9861cac31eb`; strict JSON validation, package gate and isolated consumer are present. |
| A-001 adapter mocks | Complete downstream | The independent adapter repository pins the R-001 capability semantics. |
| A-002 real observe-only adapter | Complete and merged downstream | Adapter `main` commit `56017857c10c`; consumes R-003 and passes macOS CI plus real two-daemon acceptance. |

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
