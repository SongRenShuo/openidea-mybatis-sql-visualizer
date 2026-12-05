Write code without starting the app and still see the exact SQL the database will receive.

- Mapper XML, annotation SQL, iBatis `<sqlMap>`, MyBatis-Plus and MPJ Wrapper chains: rendered to SQL with the parameters filled in
- Jump between a Mapper interface and its XML statements; hover a statement line to preview it
- Right-click a table or view in the Database tool window to describe its structure: columns, indexes, foreign keys and comments exactly as the host reports them; a value the host omits is shown as not provided, never invented
- Capture after a run from the SQL Log tab: Java agent weaving, or paste MyBatis / iBatis / Hibernate / JdbcTemplate logs to recover real parameters and timings, with clustering, slow-query and N+1 detection
- Every result is checked for dialect, unbounded writes, performance and rollback first; what cannot be decided is marked `unresolved` with its reason, never guessed
- Five tabs and 12 read-only MCP tools

When a permission is missing, the affected feature degrades and says so in the UI: enhanced capture needs `java.agent` and `127.0.0.1`, and refusing it leaves the "log to SQL" paste path working.
