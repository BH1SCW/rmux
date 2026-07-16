# 版本化 SDK 能力契约（R-003）

`rmux-sdk 0.9.0` 提供机器可读的静态能力声明，供 git-ai-chat 的保守
observe-only RMUX 适配器判断可使用的公共 SDK 表面。该声明描述编译进 crate
的能力，而不是某次连接所对应 daemon 的实时能力。

## 三种相互独立的版本

| 值 | API | 含义 |
| --- | --- | --- |
| crate 版本 | `SDK_PACKAGE_VERSION` | 提供 API 的包版本 |
| 契约版本 | `SDK_CAPABILITY_CONTRACT_VERSION` | 静态声明的 schema 和语义兼容版本 |
| 运行时 wire/capabilities | `Rmux::capabilities()` | 当前连接 daemon 实际声明的能力 |

只要声明保持兼容，crate 升级不必提升契约版本。endpoint 探测成功后，调用方
仍必须进行运行时协商；静态契约不能证明某个 daemon 支持具体操作。
`pane.snapshot` 等静态 ID 与 `protocol.capabilities` 等 daemon handshake ID
属于不同命名空间，不能混用。

`rmux-sdk` 通过 `package.metadata.rmux.independent-version = true` 声明独立
版本。发布门禁只验证它是合法的数字 SemVer，不再强制 major、minor 或 patch 与 RMUX
工作区发布线一致；消费者仍须固定兼容的 SDK 范围或不可变源码 revision。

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

JSON 顶层结构为：

```json
{
  "contract": "rmux-sdk-capabilities",
  "contract_version": 1,
  "kind": "sdk_static",
  "package": { "name": "rmux-sdk", "version": "0.9.0" },
  "capabilities": []
}
```

实际 `capabilities` 数组包含完整、顺序固定的声明。

## 状态与当前声明

`required` 是保守 observe-only 适配器的最低要求；`optional` 已公开但不是
最低路径必需；`unsupported` 明确排除在该集成边界之外；`unavailable` 表示
当前没有公共 SDK 表面。

| 状态 | 静态 capability ID |
| --- | --- |
| `required` | `endpoint.probe`、`runtime.capability_negotiation`、`session.ensure_named`、`pane.locate`、`pane.info`、`pane.snapshot`、`pane.output.sequenced_raw`、`pane.output.lag`、`transport.failure`、`identity.daemon_restart_boundary`、`identity.pane_replacement_boundary` |
| `optional` | `pane.output.start_oldest` |
| `unavailable` | `identity.daemon_instance`、`pane.output.cursor_arbitrary`、`pane.output.terminal_reason`、`pane.lifecycle.unified_stream` |
| `unsupported` | `input.send_text`、`input.send_key`、`input.broadcast` |

通用 RMUX SDK 仍有输入 API。这里的 `unsupported` 表示 observe-only 适配器
不得调用这些 API。

## Fail-closed 兼容规则

`SdkCapabilityContract::from_json` 和 serde 反序列化都会拒绝未知契约版本、
名称、字段、capability ID 和状态，也会拒绝缺项、重复项，以及同一契约版本
下的状态变化。package 元数据必须完整，但 package 版本和契约版本保持独立。
因此新增 JSON 字段必须提升契约版本，不能被旧消费者静默忽略。

## 打包门禁

运行：

```sh
cargo package -p rmux-sdk
scripts/verify-rmux-sdk-package-consumer.sh
```

第二条命令会打包 crate、将生成的 `.crate` 解压到临时目录，并构建一个独立
消费者。该消费者无法访问 workspace path dependency。CI 执行同一门禁，但
不会发布 crate。

R-001 已确认现有 Rust SDK 足以支持保守 observe-only 适配器。除非 A-002
证明四项 `unavailable` 能力之一是 RMUX 的通用必要能力，否则不启动 R-002。
