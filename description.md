写代码时不启动应用，就能看到数据库真正会收到的那条 SQL。

- mapper XML、注解 SQL、iBatis `<sqlMap>`、MyBatis-Plus 与 MPJ 的 Wrapper 链，直接还原成 SQL 并回填参数
- Mapper 接口与 XML 语句双向跳转，语句行悬停即预览
- 数据库工具窗的表/视图节点右键「Describe Table」读表结构：列、索引、外键、注释按宿主返回值原样列出，宿主没给的值标「未提供」，绝不编造
- 运行后在 SQL 日志页签捕获：Java agent 增强捕获，或粘贴 MyBatis / iBatis / Hibernate / JdbcTemplate 日志还原真实参数与耗时，带聚类去重、慢查询与 N+1 检测
- 每条结果先过方言、无界写、性能与回滚检查；判不出来标 `unresolved` 并给原因，绝不猜
- 五个页签、12 个只读 MCP 工具

某项权限缺失时，相应功能降级并在界面说明：增强捕获需要 `java.agent` 与 `127.0.0.1`，拒绝时仍可用「日志转 SQL」粘贴还原。
