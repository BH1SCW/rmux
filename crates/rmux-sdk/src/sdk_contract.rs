//! Versioned static capability contract for SDK consumers.
//!
//! This contract describes the public API and conservative semantics compiled
//! into this crate. It is not the daemon's runtime capability handshake. A
//! consumer should inspect this contract before integration and still call
//! [`crate::Rmux::capabilities`] after connecting to a daemon.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

/// Stable name of the static SDK capability contract.
pub const SDK_CAPABILITY_CONTRACT_NAME: &str = "rmux-sdk-capabilities";
/// Schema version of the static SDK capability contract.
///
/// This version is independent from both the crate version and the detached
/// RPC wire version.
pub const SDK_CAPABILITY_CONTRACT_VERSION: u32 = 1;
/// Package name recorded in the static SDK capability contract.
pub const SDK_PACKAGE_NAME: &str = env!("CARGO_PKG_NAME");
/// Package version recorded in the static SDK capability contract.
pub const SDK_PACKAGE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Identifies which capability namespace a contract describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SdkCapabilityContractKind {
    /// Public API and semantics compiled into `rmux-sdk`.
    SdkStatic,
}

/// Compatibility status of one static SDK capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SdkCapabilityStatus {
    /// Required by the conservative observe-only adapter contract.
    Required,
    /// Available but not required by the minimum observe-only path.
    Optional,
    /// Deliberately outside the observe-only integration boundary.
    Unsupported,
    /// Not exposed by the current public SDK API.
    Unavailable,
}

/// Stable identifiers in the static SDK capability namespace.
///
/// These are not daemon handshake capability strings and must never be passed
/// to [`crate::Rmux::has_capability`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SdkCapabilityId {
    /// Probe a default or explicit endpoint without starting a daemon.
    #[serde(rename = "endpoint.probe")]
    EndpointProbe,
    /// Negotiate daemon runtime capabilities after connecting.
    #[serde(rename = "runtime.capability_negotiation")]
    RuntimeCapabilityNegotiation,
    /// Idempotently ensure a named session.
    #[serde(rename = "session.ensure_named")]
    NamedSessionEnsure,
    /// Locate windows and panes, including lookup by stable in-process ID.
    #[serde(rename = "pane.locate")]
    PaneLocate,
    /// Read sticky pane and process information.
    #[serde(rename = "pane.info")]
    PaneInfo,
    /// Read the rendered terminal snapshot.
    #[serde(rename = "pane.snapshot")]
    PaneSnapshot,
    /// Observe raw output with a monotonic per-pane sequence.
    #[serde(rename = "pane.output.sequenced_raw")]
    PaneOutputSequencedRaw,
    /// Receive explicit retained-output lag notices.
    #[serde(rename = "pane.output.lag")]
    PaneOutputLag,
    /// Start an output stream from the oldest retained bytes.
    #[serde(rename = "pane.output.start_oldest")]
    PaneOutputStartOldest,
    /// Surface transport loss as a typed failure.
    #[serde(rename = "transport.failure")]
    TransportFailure,
    /// Treat reconnect as a new adapter identity epoch.
    #[serde(rename = "identity.daemon_restart_boundary")]
    DaemonRestartBoundary,
    /// Detect pane replacement by stable in-process pane ID.
    #[serde(rename = "identity.pane_replacement_boundary")]
    PaneReplacementBoundary,
    /// Public identity for a specific daemon process instance.
    #[serde(rename = "identity.daemon_instance")]
    DaemonInstanceIdentity,
    /// Resume output from an arbitrary sequence cursor.
    #[serde(rename = "pane.output.cursor_arbitrary")]
    ArbitrarySequenceCursor,
    /// Distinguish EOF, subscription removal, and other terminal reasons.
    #[serde(rename = "pane.output.terminal_reason")]
    TypedTerminalReason,
    /// Observe output and all lifecycle changes through one live stream.
    #[serde(rename = "pane.lifecycle.unified_stream")]
    UnifiedLifecycleStream,
    /// Send literal text to a pane.
    #[serde(rename = "input.send_text")]
    SendText,
    /// Send a key event to a pane.
    #[serde(rename = "input.send_key")]
    SendKey,
    /// Atomically send bounded literal text plus Enter when a snapshot revision matches.
    #[serde(rename = "input.guarded_text_and_enter")]
    GuardedTextAndEnter,
    /// Broadcast input to multiple panes.
    #[serde(rename = "input.broadcast")]
    BroadcastInput,
}

/// Package metadata carried by the static contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SdkPackageInfo {
    name: String,
    version: String,
}

impl SdkPackageInfo {
    /// Crate package name that emitted this declaration.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Crate package version that emitted this declaration.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }
}

/// One capability entry in the static contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SdkCapabilityDeclaration {
    id: SdkCapabilityId,
    status: SdkCapabilityStatus,
}

impl SdkCapabilityDeclaration {
    /// Stable static capability identifier.
    #[must_use]
    pub const fn id(&self) -> SdkCapabilityId {
        self.id
    }

    /// Compatibility status fixed by this contract version.
    #[must_use]
    pub const fn status(&self) -> SdkCapabilityStatus {
        self.status
    }
}

/// Validated, versioned static capability declaration for `rmux-sdk`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SdkCapabilityContract {
    contract: String,
    contract_version: u32,
    kind: SdkCapabilityContractKind,
    package: SdkPackageInfo,
    capabilities: Vec<SdkCapabilityDeclaration>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SdkCapabilityContractWire {
    contract: String,
    contract_version: u32,
    kind: SdkCapabilityContractKind,
    package: SdkPackageInfo,
    capabilities: Vec<SdkCapabilityDeclaration>,
}

const CURRENT_CAPABILITIES: &[SdkCapabilityDeclaration] = &[
    required(SdkCapabilityId::EndpointProbe),
    required(SdkCapabilityId::RuntimeCapabilityNegotiation),
    required(SdkCapabilityId::NamedSessionEnsure),
    required(SdkCapabilityId::PaneLocate),
    required(SdkCapabilityId::PaneInfo),
    required(SdkCapabilityId::PaneSnapshot),
    required(SdkCapabilityId::PaneOutputSequencedRaw),
    required(SdkCapabilityId::PaneOutputLag),
    optional(SdkCapabilityId::PaneOutputStartOldest),
    required(SdkCapabilityId::TransportFailure),
    required(SdkCapabilityId::DaemonRestartBoundary),
    required(SdkCapabilityId::PaneReplacementBoundary),
    unavailable(SdkCapabilityId::DaemonInstanceIdentity),
    unavailable(SdkCapabilityId::ArbitrarySequenceCursor),
    unavailable(SdkCapabilityId::TypedTerminalReason),
    unavailable(SdkCapabilityId::UnifiedLifecycleStream),
    unsupported(SdkCapabilityId::SendText),
    unsupported(SdkCapabilityId::SendKey),
    optional(SdkCapabilityId::GuardedTextAndEnter),
    unsupported(SdkCapabilityId::BroadcastInput),
];

const fn required(id: SdkCapabilityId) -> SdkCapabilityDeclaration {
    SdkCapabilityDeclaration {
        id,
        status: SdkCapabilityStatus::Required,
    }
}

const fn optional(id: SdkCapabilityId) -> SdkCapabilityDeclaration {
    SdkCapabilityDeclaration {
        id,
        status: SdkCapabilityStatus::Optional,
    }
}

const fn unsupported(id: SdkCapabilityId) -> SdkCapabilityDeclaration {
    SdkCapabilityDeclaration {
        id,
        status: SdkCapabilityStatus::Unsupported,
    }
}

const fn unavailable(id: SdkCapabilityId) -> SdkCapabilityDeclaration {
    SdkCapabilityDeclaration {
        id,
        status: SdkCapabilityStatus::Unavailable,
    }
}

impl SdkCapabilityContract {
    /// Builds the static declaration compiled into this crate.
    #[must_use]
    pub fn current() -> Self {
        Self {
            contract: SDK_CAPABILITY_CONTRACT_NAME.to_owned(),
            contract_version: SDK_CAPABILITY_CONTRACT_VERSION,
            kind: SdkCapabilityContractKind::SdkStatic,
            package: SdkPackageInfo {
                name: SDK_PACKAGE_NAME.to_owned(),
                version: SDK_PACKAGE_VERSION.to_owned(),
            },
            capabilities: CURRENT_CAPABILITIES.to_vec(),
        }
    }

    /// Parses and validates a JSON declaration, rejecting incompatible input.
    pub fn from_json(json: &str) -> Result<Self, SdkCapabilityContractError> {
        let wire = serde_json::from_str(json)
            .map_err(|error| SdkCapabilityContractError::InvalidJson(error.to_string()))?;
        Self::try_from_wire(wire)
    }

    /// Serializes this validated declaration as deterministic pretty JSON.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Stable contract name.
    #[must_use]
    pub fn contract_name(&self) -> &str {
        &self.contract
    }

    /// Contract schema version, independent from package and wire versions.
    #[must_use]
    pub const fn contract_version(&self) -> u32 {
        self.contract_version
    }

    /// Namespace described by this declaration.
    #[must_use]
    pub const fn kind(&self) -> SdkCapabilityContractKind {
        self.kind
    }

    /// Package metadata for the crate that emitted this declaration.
    #[must_use]
    pub const fn package(&self) -> &SdkPackageInfo {
        &self.package
    }

    /// Complete capability list for this contract version.
    #[must_use]
    pub fn capabilities(&self) -> &[SdkCapabilityDeclaration] {
        &self.capabilities
    }

    /// Returns the status of a capability in this complete declaration.
    #[must_use]
    pub fn status(&self, id: SdkCapabilityId) -> SdkCapabilityStatus {
        self.capabilities
            .iter()
            .find(|entry| entry.id == id)
            .map_or(SdkCapabilityStatus::Unavailable, |entry| entry.status)
    }

    fn try_from_wire(wire: SdkCapabilityContractWire) -> Result<Self, SdkCapabilityContractError> {
        if wire.contract != SDK_CAPABILITY_CONTRACT_NAME {
            return Err(SdkCapabilityContractError::UnsupportedContractName(
                wire.contract,
            ));
        }
        if wire.contract_version != SDK_CAPABILITY_CONTRACT_VERSION {
            return Err(SdkCapabilityContractError::UnsupportedContractVersion(
                wire.contract_version,
            ));
        }
        if wire.package.name != SDK_PACKAGE_NAME {
            return Err(SdkCapabilityContractError::UnexpectedPackageName(
                wire.package.name,
            ));
        }
        if wire.package.version.trim().is_empty() {
            return Err(SdkCapabilityContractError::InvalidPackageVersion);
        }

        let mut seen = HashSet::with_capacity(wire.capabilities.len());
        for entry in &wire.capabilities {
            if !seen.insert(entry.id) {
                return Err(SdkCapabilityContractError::DuplicateCapability(entry.id));
            }
        }

        for expected in CURRENT_CAPABILITIES {
            let Some(actual) = wire
                .capabilities
                .iter()
                .find(|entry| entry.id == expected.id)
            else {
                return Err(SdkCapabilityContractError::MissingCapability(expected.id));
            };
            if actual.status != expected.status {
                return Err(SdkCapabilityContractError::UnexpectedStatus {
                    id: expected.id,
                    expected: expected.status,
                    actual: actual.status,
                });
            }
        }

        if wire.capabilities.len() != CURRENT_CAPABILITIES.len() {
            return Err(SdkCapabilityContractError::UnexpectedCapabilityCount {
                expected: CURRENT_CAPABILITIES.len(),
                actual: wire.capabilities.len(),
            });
        }

        Ok(Self {
            contract: wire.contract,
            contract_version: wire.contract_version,
            kind: wire.kind,
            package: wire.package,
            capabilities: wire.capabilities,
        })
    }
}

impl<'de> Deserialize<'de> for SdkCapabilityContract {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = SdkCapabilityContractWire::deserialize(deserializer)?;
        Self::try_from_wire(wire).map_err(D::Error::custom)
    }
}

/// Returns the static SDK capability contract compiled into this crate.
#[must_use]
pub fn sdk_capability_contract() -> SdkCapabilityContract {
    SdkCapabilityContract::current()
}

/// Validation failure for an external static capability declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdkCapabilityContractError {
    /// JSON shape, field, capability ID, or status was invalid.
    InvalidJson(String),
    /// The document used a different contract name.
    UnsupportedContractName(String),
    /// The document used an unsupported contract schema version.
    UnsupportedContractVersion(u32),
    /// The document claimed to describe a different package.
    UnexpectedPackageName(String),
    /// The document omitted usable package version metadata.
    InvalidPackageVersion,
    /// A capability appeared more than once.
    DuplicateCapability(SdkCapabilityId),
    /// A required contract entry was absent.
    MissingCapability(SdkCapabilityId),
    /// A capability status changed without a contract version change.
    UnexpectedStatus {
        /// Capability whose status was incompatible.
        id: SdkCapabilityId,
        /// Status fixed by the current contract version.
        expected: SdkCapabilityStatus,
        /// Status supplied by the input declaration.
        actual: SdkCapabilityStatus,
    },
    /// The declaration contained an unexpected number of entries.
    UnexpectedCapabilityCount {
        /// Number fixed by the current contract version.
        expected: usize,
        /// Number supplied by the input declaration.
        actual: usize,
    },
}

impl fmt::Display for SdkCapabilityContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(message) => {
                write!(formatter, "invalid SDK capability JSON: {message}")
            }
            Self::UnsupportedContractName(name) => {
                write!(formatter, "unsupported SDK capability contract `{name}`")
            }
            Self::UnsupportedContractVersion(version) => write!(
                formatter,
                "unsupported SDK capability contract version {version}"
            ),
            Self::UnexpectedPackageName(name) => {
                write!(formatter, "unexpected SDK capability package `{name}`")
            }
            Self::InvalidPackageVersion => write!(formatter, "invalid rmux-sdk package version"),
            Self::DuplicateCapability(id) => {
                write!(formatter, "duplicate SDK capability {id:?}")
            }
            Self::MissingCapability(id) => write!(formatter, "missing SDK capability {id:?}"),
            Self::UnexpectedStatus {
                id,
                expected,
                actual,
            } => write!(
                formatter,
                "unexpected status for {id:?}: expected {expected:?}, got {actual:?}"
            ),
            Self::UnexpectedCapabilityCount { expected, actual } => write!(
                formatter,
                "unexpected SDK capability count: expected {expected}, got {actual}"
            ),
        }
    }
}

impl Error for SdkCapabilityContractError {}

#[cfg(test)]
mod tests {
    use super::{
        sdk_capability_contract, SdkCapabilityContract, SdkCapabilityId, SdkCapabilityStatus,
    };

    #[test]
    fn serde_deserialization_enforces_validation() {
        let json = sdk_capability_contract()
            .to_json()
            .expect("serialize contract");
        let decoded: SdkCapabilityContract = serde_json::from_str(&json).expect("valid contract");

        assert_eq!(decoded, sdk_capability_contract());
        assert_eq!(
            decoded.status(SdkCapabilityId::SendText),
            SdkCapabilityStatus::Unsupported
        );
    }
}
