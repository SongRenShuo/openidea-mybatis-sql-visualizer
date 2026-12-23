后续版本登记更新到 **2026.12.23**（2026.12.17 之后的下一个正式版；2026.12.22 未单独发行）。

## 本版变更

- 能力基线抬到插件 API 1.25（`engines.openidea ^1.25`，需要 OpenIDEA 0.1.62 或更高；能力清单未变，升级不需要重新授权）。
- 编辑器右键 `SQL Visualizer` 子菜单按文件类型收口（插件 API 1.25 起宿主才对 `editor.context` 菜单求 `resourceExtname`）：预览 SQL / 预览 diff 只在 `.xml` / `.java` / `.sql`，生成 CRUD 只在 `.java`，SQL→Java 与 EXPLAIN 在 `.sql` / `.xml` / `.java`，打开工作台恒显示。
- 增强捕获（agent 通道）行也能跳转 / 屏蔽了：来源从 agent 的候选栈与方法键派生（`focus_key` 不再只看 logger 前缀），栈摘要按 `<-` 切帧，`jump_java` 在 logger 来源缺失或索引未命中时按候选栈回退，「屏蔽此方法」改读派生来源。
- 修复：Spring Boot 彩色控制台 ANSI 转义序列导致行没有来源；同一文件 `\\` 与 `/` 两种路径拼写导致「索引里找不到」；Logback 单字母大写缩写（`c.s.m.m.U`）跳转失败；历史页签右键菜单点击被 state 推送清空。
- 其余为 2026.12.17 之后累积的改动（2026.12.22 物料 + 增强捕获）：mapper XML 编辑器补全 / 折叠 / OGNL 着色、Wrapper / MPJ 渲染补齐、日志行调用栈、捕获暂停 / 恢复、iBatis 2.x 与 ShardingSphere 日志族、预览参数区与四档分享、设置导出 / 导入、`param_limit_exceeded` 规则等。

## 校验读数

- 版本 `2026.12.23` 正式版由 CI `release.yml` 构建（单一构建者），tag 已在 GitHub + Gitee 双端。
- 资产 `songrenshuo.mybatis-sql-visualizer-2026.12.23.oiplugin`，1,960,596 字节，sha256 `c7e1adc304de850ffa73a5b5c664bf384f28920eed5cacf88d2e1f1abc0fc8a1`：CI 自报 == GitHub 资产 == Gitee 资产 == 两端下载物实算，逐字节一致。
- release.yml run `51261632461` conclusion=success（build + sign + verify / GitHub Release / Gitee mirror 三作业全绿）；两端 prerelease=false。
- 装包真机验收（OpenIDEA 0.1.63-nightly.20261222）：安装态可加载（packageHash `5ace790b…`）、grants 同能力集静默跟随 2026.12.23（14 项不变）、CDP 冒烟 7/7 PASS、编辑器右键菜单矩阵 .java 6 / .sql 5 / .xml 5 / .json 仅「打开工作台」。
- 能力基线 `^1.25`（需 OpenIDEA 0.1.62+），能力清单未变。

按 registry README，`[[versions]]` 保留历史条目并追加 2026.12.23 一条。
