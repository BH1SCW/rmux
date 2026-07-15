# 外部适配器集成进度

最后更新：2026-07-15

| Goal | 状态 | 证据 / 决策 |
| --- | --- | --- |
| R-001 能力基线 | 已完成并合并 | 实现提交 `9114299d836b`，个人 fork PR #1；Rust SDK 足以支持保守 observe-only 集成。 |
| R-002 协议/API 缺口 | 未触发 | daemon identity、任意 cursor、typed terminal reason 和统一 lifecycle stream 仅在 A-002 证明存在通用需求时启动。 |
| R-003 版本化 SDK 声明 | 已完成并合并 | `rmux-sdk 0.8.1`，契约版本 1，实现提交 `453554633ca2`，个人 fork 合并提交 `f9861cac31eb`；已具备严格 JSON 校验、打包门禁和隔离消费者。 |
| R-004 guarded pane input | 已在个人 fork 分支完成 | 分支 `codex/r-004-guarded-pane-input`，最终提交 `8db74827cd5f`；新增 capability-gated、generation/revision 双门禁的单次文本加 Enter 请求。未提交到上游。 |
| A-001 适配器 mock | 下游已完成 | 独立适配器仓库已固定 R-001 能力语义。 |
| A-002 真实 observe-only 适配器 | 下游已完成并合并 | adapter `main` 提交 `56017857c10c`；已消费 R-003，并通过 macOS CI 和真实双 daemon 验收。 |
| A-005 Codex 安全唤醒 | 下游已实现，待真实演示 | Adapter 提交 `c03856a8f721` 固定 R-004 `8db74827cd5f`；130 项回归和独立复审通过，尚未合并或发布。 |

## A-002 依赖方式

在 `rmux-sdk 0.8.1` 正式发布前，精确固定 fork 的实现提交：

```toml
[dependencies]
rmux-sdk = { git = "https://github.com/BH1SCW/rmux.git", rev = "f9861cac31eb", version = "0.8.1", default-features = false }
```

未来经过单独批准并发布到 crates.io 后，改为：

```toml
rmux-sdk = { version = "=0.8.1", default-features = false }
```

A-002 从 `sdk_capability_contract()` 开始并校验契约版本 1；随后通过
`Rmux` 探测/连接、协商 daemon 运行时能力、ensure 命名 session、使用 daemon
进程内稳定的 `PaneId` 定位 pane、读取 `info()` 和 `snapshot()`，最后建立带
sequence 的原始输出流。发生 lag 时标记历史 degraded 并刷新状态；transport
failure 时创建新的 adapter connection epoch，丢弃全部旧 RMUX handle 和身份。

A-002 不得调用 `send_text`、`send_key` 或 broadcast input，也不得声称支持
精确重连恢复、daemon-instance identity、typed terminal reason 或统一 lifecycle
stream。

## R-004 / A-005 安全输入边界

R-004 没有改变 A-002 的 observe-only 契约，而是增加独立 runtime capability
`sdk.pane.input.guarded`。公开 SDK 方法要求调用方同时提交稳定 `PaneId`、预期 pane
generation、预期 snapshot revision 和不超过 512 bytes 且无控制字符的 literal text。
daemon 在同一受控临界区重新解析 pane、校验 generation/revision，并将 literal text 与
编码后的 Enter 作为一个有界 PTY 写入。generation 或 revision 不匹配返回 typed error，
保证零输入。

Adapter A-005 只通过这个新方法发送编译期固定的 native-inbox 提示，不允许消息正文、
metadata、命令或第三方输入进入 PTY。无条件 `send_text`、`send_key` 和 broadcast 对
Adapter 仍为 unsupported。PTY `write_all` 失败仍可能产生部分写入，因此 Adapter 必须将
该次尝试持久化为 `outcome-unknown` 并禁止自动重试。

当前固定依赖：

```toml
[dependencies]
rmux-sdk = { git = "https://github.com/BH1SCW/rmux.git", rev = "8db74827cd5f", version = "0.8.1", default-features = false }
```

R-004 已通过 proto typed-error、daemon mismatch 零输入、SDK live-daemon guarded input
专项测试，以及相关 workspace Clippy。下一门槛是使用该提交构建的真实 RMUX daemon
完成 Adapter 的 detached Codex 安全唤醒演示。
