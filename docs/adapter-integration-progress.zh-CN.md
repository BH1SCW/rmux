# 外部适配器集成进度

最后更新：2026-07-14

| Goal | 状态 | 证据 / 决策 |
| --- | --- | --- |
| R-001 能力基线 | 已完成并合并 | 实现提交 `9114299d836b`，个人 fork PR #1；Rust SDK 足以支持保守 observe-only 集成。 |
| R-002 协议/API 缺口 | 未触发 | daemon identity、任意 cursor、typed terminal reason 和统一 lifecycle stream 仅在 A-002 证明存在通用需求时启动。 |
| R-003 版本化 SDK 声明 | 已完成并合并 | `rmux-sdk 0.8.1`，契约版本 1，实现提交 `453554633ca2`，个人 fork 合并提交 `f9861cac31eb`；已具备严格 JSON 校验、打包门禁和隔离消费者。 |
| A-001 适配器 mock | 下游已完成 | 独立适配器仓库已固定 R-001 能力语义。 |
| A-002 真实 observe-only 适配器 | 下游已完成并合并 | adapter `main` 提交 `56017857c10c`；已消费 R-003，并通过 macOS CI 和真实双 daemon 验收。 |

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
