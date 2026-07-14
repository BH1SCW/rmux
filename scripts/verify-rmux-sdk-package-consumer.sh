#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/rmux-sdk-package-consumer.XXXXXX")"
trap 'rm -rf "$tmp_root"' EXIT

package_target="$tmp_root/package-target"
package_args=(package -p rmux-sdk --locked --target-dir "$package_target")
if [[ "${RMUX_SDK_PACKAGE_ALLOW_DIRTY:-0}" == "1" ]]; then
    package_args+=(--allow-dirty)
fi

cd "$repo_root"
cargo "${package_args[@]}"

set -- "$package_target"/package/rmux-sdk-*.crate
if [[ "$#" -ne 1 || ! -f "$1" ]]; then
    echo "expected exactly one packaged rmux-sdk crate" >&2
    exit 1
fi
package_archive="$1"

mkdir -p "$tmp_root/vendor"
tar -xzf "$package_archive" -C "$tmp_root/vendor"
set -- "$tmp_root"/vendor/rmux-sdk-*
if [[ "$#" -ne 1 || ! -d "$1" ]]; then
    echo "expected exactly one unpacked rmux-sdk package" >&2
    exit 1
fi
sdk_dir="$1"

mkdir -p "$tmp_root/consumer/src"
cat >"$tmp_root/consumer/Cargo.toml" <<EOF
[package]
name = "rmux-sdk-package-consumer"
version = "0.1.0"
edition = "2021"
publish = false

[dependencies]
rmux-sdk = { path = "$sdk_dir", default-features = false }
serde_json = "1.0"
EOF

cat >"$tmp_root/consumer/src/main.rs" <<'EOF'
use rmux_sdk::{
    sdk_capability_contract, SdkCapabilityContract, SdkCapabilityId, SdkCapabilityStatus,
    SDK_CAPABILITY_CONTRACT_VERSION, SDK_PACKAGE_VERSION,
};

fn main() {
    let contract = sdk_capability_contract();
    assert_eq!(contract.contract_version(), SDK_CAPABILITY_CONTRACT_VERSION);
    assert_eq!(contract.package().version(), SDK_PACKAGE_VERSION);
    assert_eq!(
        contract.status(SdkCapabilityId::PaneOutputSequencedRaw),
        SdkCapabilityStatus::Required
    );
    assert_eq!(
        contract.status(SdkCapabilityId::SendText),
        SdkCapabilityStatus::Unsupported
    );

    let json = contract.to_json().expect("serialize static SDK contract");
    let parsed = SdkCapabilityContract::from_json(&json).expect("validate static SDK contract");
    assert_eq!(parsed, contract);
    println!("{json}");
}
EOF

consumer_target="$tmp_root/consumer-target"
cargo generate-lockfile --manifest-path "$tmp_root/consumer/Cargo.toml"
CARGO_TARGET_DIR="$consumer_target" \
    cargo run --locked --manifest-path "$tmp_root/consumer/Cargo.toml" >/dev/null

echo "verified packaged rmux-sdk with an isolated consumer"
