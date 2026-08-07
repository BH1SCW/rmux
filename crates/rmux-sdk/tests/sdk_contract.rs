use rmux_sdk::{
    sdk_capability_contract, SdkCapabilityContract, SdkCapabilityContractError,
    SdkCapabilityContractKind, SdkCapabilityId, SdkCapabilityStatus, SDK_CAPABILITY_CONTRACT_NAME,
    SDK_CAPABILITY_CONTRACT_VERSION, SDK_PACKAGE_NAME, SDK_PACKAGE_VERSION,
};
use serde_json::{json, Value};

fn current_json() -> Value {
    serde_json::to_value(sdk_capability_contract()).expect("serialize current contract")
}

fn parse(value: &Value) -> Result<SdkCapabilityContract, SdkCapabilityContractError> {
    SdkCapabilityContract::from_json(&serde_json::to_string(value).expect("serialize fixture"))
}

#[test]
fn current_contract_has_stable_versions_and_complete_statuses() {
    let contract = sdk_capability_contract();

    assert_eq!(contract.contract_name(), SDK_CAPABILITY_CONTRACT_NAME);
    assert_eq!(contract.contract_version(), SDK_CAPABILITY_CONTRACT_VERSION);
    assert_eq!(contract.kind(), SdkCapabilityContractKind::SdkStatic);
    assert_eq!(contract.package().name(), SDK_PACKAGE_NAME);
    assert_eq!(contract.package().version(), SDK_PACKAGE_VERSION);
    assert_eq!(SDK_PACKAGE_VERSION, "0.10.0");
    assert_eq!(contract.capabilities().len(), 20);

    for status in [
        SdkCapabilityStatus::Required,
        SdkCapabilityStatus::Optional,
        SdkCapabilityStatus::Unsupported,
        SdkCapabilityStatus::Unavailable,
    ] {
        assert!(
            contract
                .capabilities()
                .iter()
                .any(|entry| entry.status() == status),
            "contract must represent {status:?}"
        );
    }
}

#[test]
fn json_round_trip_is_stable_and_identifies_static_sdk_contract() {
    let contract = sdk_capability_contract();
    let first = contract.to_json().expect("serialize contract");
    let decoded = SdkCapabilityContract::from_json(&first).expect("parse contract");
    let second = decoded.to_json().expect("serialize decoded contract");

    assert_eq!(decoded, contract);
    assert_eq!(second, first);

    let value: Value = serde_json::from_str(&first).expect("JSON object");
    assert_eq!(value["kind"], "sdk_static");
    assert!(value.get("wire_version").is_none());
    assert!(first.contains("runtime.capability_negotiation"));
    assert!(!first.contains("protocol.capabilities"));
}

#[test]
fn contract_version_is_independent_from_package_version() {
    let mut compatible_patch = current_json();
    compatible_patch["package"]["version"] = json!("0.8.99");
    let parsed = parse(&compatible_patch).expect("same contract version remains compatible");
    assert_eq!(parsed.package().version(), "0.8.99");

    let mut empty_version = current_json();
    empty_version["package"]["version"] = json!("");
    assert_eq!(
        parse(&empty_version),
        Err(SdkCapabilityContractError::InvalidPackageVersion)
    );
}

#[test]
fn observe_only_surface_is_required_and_input_is_unsupported() {
    let contract = sdk_capability_contract();

    for id in [
        SdkCapabilityId::EndpointProbe,
        SdkCapabilityId::RuntimeCapabilityNegotiation,
        SdkCapabilityId::NamedSessionEnsure,
        SdkCapabilityId::PaneLocate,
        SdkCapabilityId::PaneInfo,
        SdkCapabilityId::PaneSnapshot,
        SdkCapabilityId::PaneOutputSequencedRaw,
        SdkCapabilityId::PaneOutputLag,
        SdkCapabilityId::TransportFailure,
        SdkCapabilityId::DaemonRestartBoundary,
        SdkCapabilityId::PaneReplacementBoundary,
    ] {
        assert_eq!(contract.status(id), SdkCapabilityStatus::Required);
    }

    assert_eq!(
        contract.status(SdkCapabilityId::PaneOutputStartOldest),
        SdkCapabilityStatus::Optional
    );

    for id in [
        SdkCapabilityId::SendText,
        SdkCapabilityId::SendKey,
        SdkCapabilityId::BroadcastInput,
    ] {
        assert_eq!(contract.status(id), SdkCapabilityStatus::Unsupported);
    }

    assert_eq!(
        contract.status(SdkCapabilityId::GuardedTextAndEnter),
        SdkCapabilityStatus::Optional
    );
}

#[test]
fn known_r002_gaps_are_unavailable() {
    let contract = sdk_capability_contract();

    for id in [
        SdkCapabilityId::DaemonInstanceIdentity,
        SdkCapabilityId::ArbitrarySequenceCursor,
        SdkCapabilityId::TypedTerminalReason,
        SdkCapabilityId::UnifiedLifecycleStream,
    ] {
        assert_eq!(contract.status(id), SdkCapabilityStatus::Unavailable);
    }
}

#[test]
fn unknown_contract_version_fails_closed() {
    let mut value = current_json();
    value["contract_version"] = json!(SDK_CAPABILITY_CONTRACT_VERSION + 1);

    assert_eq!(
        parse(&value),
        Err(SdkCapabilityContractError::UnsupportedContractVersion(
            SDK_CAPABILITY_CONTRACT_VERSION + 1
        ))
    );
}

#[test]
fn illegal_status_and_unknown_capability_fail_closed() {
    let mut illegal_status = current_json();
    illegal_status["capabilities"][0]["status"] = json!("experimental");
    assert!(matches!(
        parse(&illegal_status),
        Err(SdkCapabilityContractError::InvalidJson(_))
    ));

    let mut unknown_id = current_json();
    unknown_id["capabilities"][0]["id"] = json!("daemon.instance.magic");
    assert!(matches!(
        parse(&unknown_id),
        Err(SdkCapabilityContractError::InvalidJson(_))
    ));
}

#[test]
fn missing_duplicate_and_status_drift_fail_closed() {
    let mut missing = current_json();
    missing["capabilities"]
        .as_array_mut()
        .expect("capability array")
        .remove(0);
    assert!(matches!(
        parse(&missing),
        Err(SdkCapabilityContractError::MissingCapability(_))
    ));

    let mut duplicate = current_json();
    let duplicate_entry = duplicate["capabilities"][0].clone();
    duplicate["capabilities"]
        .as_array_mut()
        .expect("capability array")
        .push(duplicate_entry);
    assert!(matches!(
        parse(&duplicate),
        Err(SdkCapabilityContractError::DuplicateCapability(_))
    ));

    let mut drift = current_json();
    drift["capabilities"][0]["status"] = json!("optional");
    assert!(matches!(
        parse(&drift),
        Err(SdkCapabilityContractError::UnexpectedStatus { .. })
    ));
}

#[test]
fn unknown_extension_fields_and_incomplete_shape_fail_closed() {
    let mut extension = current_json();
    extension["future_extension"] = json!({"enabled": true});
    assert!(matches!(
        parse(&extension),
        Err(SdkCapabilityContractError::InvalidJson(_))
    ));

    let mut nested_extension = current_json();
    nested_extension["capabilities"][0]["runtime_capability"] = json!("protocol.capabilities");
    assert!(matches!(
        parse(&nested_extension),
        Err(SdkCapabilityContractError::InvalidJson(_))
    ));

    let mut incomplete = current_json();
    incomplete
        .as_object_mut()
        .expect("contract object")
        .remove("capabilities");
    assert!(matches!(
        parse(&incomplete),
        Err(SdkCapabilityContractError::InvalidJson(_))
    ));
}

#[test]
fn serde_entry_point_also_fails_closed() {
    let mut value = current_json();
    value["contract_version"] = json!(42);

    let error = serde_json::from_value::<SdkCapabilityContract>(value)
        .expect_err("serde must run contract validation");
    assert!(error
        .to_string()
        .contains("unsupported SDK capability contract version 42"));
}
