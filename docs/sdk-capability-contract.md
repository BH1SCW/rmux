# Versioned SDK capability contract (R-003)

`rmux-sdk 0.9.0` exposes a machine-readable declaration of the public SDK
surface that the conservative git-ai-chat RMUX adapter may use. The declaration
is static: it describes the crate that was compiled, not whichever daemon a
client happens to reach.

## Three independent versions

| Value | API | Meaning |
| --- | --- | --- |
| Crate version | `SDK_PACKAGE_VERSION` | Package release containing the API |
| Contract version | `SDK_CAPABILITY_CONTRACT_VERSION` | Schema and semantic compatibility of the static declaration |
| Runtime wire/capabilities | `Rmux::capabilities()` | Features advertised by one connected daemon |

A package update does not require a contract update when the declaration stays
compatible. A consumer must still negotiate runtime capabilities after endpoint
probe; the static contract is not proof that a particular daemon supports an
operation. Static IDs such as `pane.snapshot` are deliberately separate from
daemon handshake IDs such as `protocol.capabilities`.

`rmux-sdk` declares `package.metadata.rmux.independent-version = true`. Release
gates therefore validate it as a numeric SemVer release without forcing its
major, minor, or patch components to match the RMUX workspace release line.
Consumers must still pin a compatible SDK range or immutable source revision.

## API

```rust
use rmux_sdk::{
    sdk_capability_contract, SdkCapabilityContract, SdkCapabilityId,
    SdkCapabilityStatus,
};

let contract = sdk_capability_contract();
assert_eq!(
    contract.status(SdkCapabilityId::PaneOutputSequencedRaw),
    SdkCapabilityStatus::Required,
);

let json = contract.to_json()?;
let validated = SdkCapabilityContract::from_json(&json)?;
assert_eq!(validated, contract);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The JSON top level is:

```json
{
  "contract": "rmux-sdk-capabilities",
  "contract_version": 1,
  "kind": "sdk_static",
  "package": { "name": "rmux-sdk", "version": "0.9.0" },
  "capabilities": []
}
```

The real `capabilities` array is complete and deterministically ordered.

## Statuses and current declaration

`required` is part of the minimum conservative observe-only integration;
`optional` is public but not required for that minimum; `unsupported` is
intentionally outside the integration boundary; `unavailable` has no current
public SDK surface.

| Status | Static capability IDs |
| --- | --- |
| `required` | `endpoint.probe`, `runtime.capability_negotiation`, `session.ensure_named`, `pane.locate`, `pane.info`, `pane.snapshot`, `pane.output.sequenced_raw`, `pane.output.lag`, `transport.failure`, `identity.daemon_restart_boundary`, `identity.pane_replacement_boundary` |
| `optional` | `pane.output.start_oldest` |
| `unavailable` | `identity.daemon_instance`, `pane.output.cursor_arbitrary`, `pane.output.terminal_reason`, `pane.lifecycle.unified_stream` |
| `unsupported` | `input.send_text`, `input.send_key`, `input.broadcast` |

Input APIs still exist in the general RMUX SDK. `unsupported` means the
observe-only adapter contract must not call them.

## Fail-closed compatibility

`SdkCapabilityContract::from_json` and serde deserialization reject unknown
contract versions, names, fields, capability IDs and statuses. They also reject
missing or duplicate entries and status changes under the same contract
version. Package metadata must be present, but package and contract versions
remain independent. Additive JSON fields therefore require a new contract
version rather than being silently ignored.

## Package gate

Run:

```sh
cargo package -p rmux-sdk
scripts/verify-rmux-sdk-package-consumer.sh
```

The second command packages the crate, unpacks the generated `.crate` into a
temporary directory, and builds a separate consumer against it. No workspace
path dependency is available to that consumer. CI runs the same gate without
publishing a crate.

R-001 concluded that the existing Rust SDK is sufficient for a conservative
observe-only adapter. R-002 remains closed unless A-002 demonstrates that one
of the four `unavailable` entries is required in general-purpose RMUX.
