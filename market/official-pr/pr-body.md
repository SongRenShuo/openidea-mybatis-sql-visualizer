后续版本登记更新到 **2026.12.24**（2026.12.23 之后的下一个正式版，同日重发已带最新改动）。

## 本版变更

- 增强捕获（agent 通道）：队列溢出后的聚合事件保留来源 / 调用栈 / 线程 / 数据库角标 / 参数（此前 `×N` 聚合行无来源可跳、无调用栈、无角标、参数停在 `?`）。
- 日志列表不再画 `[调用栈 N]` 芯片与悬停弹层（对齐 IntelliJ 原版：调用栈在 SQL 预览页查看）；鼠标悬停 SQL 行不再弹原生白底提示。
- SQL 预览页调用栈：meta 行内联摘要、悬停按帧列出（标题带线程名）、点帧跳源码、底部复制全文（对齐原版 `SqlPreviewPanel`）。
- 增强捕获行「跳转到 Java」按 agent 上报的 `sf`/`sl` 源码位置跳转，不依赖 Java 方法索引（IDE 重启后索引未收录也能跳）；`Simple#method` 与索引查找兜底。
- 其余为 2026.12.17 之后累积的改动（详见 `docs/registry` 历史条目）。

## 校验读数

- 版本 `2026.12.24` 由 CI `release.yml` 单一构建者构建；tag 在 GitHub + Gitee 双端（`3a8ba0838eab9cbf71d3d5d367cdaf89772bc5b6`）。
- 资产 `songrenshuo.mybatis-sql-visualizer-2026.12.24.oiplugin`，1,965,897 字节，sha256 `5c57091e747f72055a17a3b1dd7f220bcb63e71badc78d8635b079bea9895941`：CI 自报 == GitHub 资产 == Gitee 资产 == 两端下载实算，逐字节一致。
- release.yml run `51512526650` conclusion=success（build + sign + verify / GitHub Release / Gitee mirror 三作业全绿；Gitee mirror 前两次被网络重置，第三次重跑转绿）。
- 真机验收（linked dev，OpenIDEA 0.1.63-nightly.20261222）：制造队列溢出后读到 3 条 `c=4` 聚合事件，逐条带 `mk/sf/sl/th/url/p/sd`；面板聚合行 `focus_key` / `[MySQL]` 角标 / `thread` / `stack_digest` / 参数还原齐全。
- 能力基线 `^1.25`（需 OpenIDEA 0.1.62+），能力清单未变。

按 registry README，`[[versions]]` 保留历史条目并追加 2026.12.24 一条。
