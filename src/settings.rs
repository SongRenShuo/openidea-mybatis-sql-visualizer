//! Settings schema and accessors (T2-3).
//!
//! The manifest declares `[contributes.settings] title` plus eight pages
//! (`settings/ui-actions.json`, `shortcuts.json`, `sql-preview.json`,
//! `table-mapping.json`, `sql-log.json`, `mcp.json`, `about.json` and
//! `engine.json`); the IDE generates one page per file under the plugin's
//! Settings node. [`DEFINITIONS`] mirrors them in code so callers can enumerate
//! keys, defaults and which changes need reopening the IDE. The tests keep the
//! two in sync.
//!
//! Code reads values through the `get_*` helpers, which fall back to the default
//! when a stored value has the wrong type or the user never touched the setting.

use openidea_plugin::host;

/// The dialect names matching `core::dialect::all()`, for the enum choice.
pub const DIALECTS: &[&str] = &[
    "MySQL",
    "PostgreSQL",
    "Oracle",
    "SQL Server",
    "H2",
    "SQLite",
    "MariaDB",
    "DM（达梦）",
    "KingBase（人大金仓）",
    "OceanBase",
    "openGauss",
    "GaussDB",
    "HighGo",
    "Vastbase",
    "GoldenDB",
];

/// Groups share a heading on the generated page, in this order.
///
/// The last group holds the C-tier keys of the audit in §4.3 of
/// `docs/开发计划/20261203-1710-T-设置项假接线清账-开发计划.md` — the rows this
/// build has no channel for. The host's `SettingSchema` has no `disabled` /
/// `readOnly` flag (`crates/ide-host/src/plugins/ui_points.rs`), so the page
/// cannot grey them out; they sit in one group at the end whose heading and
/// titles say "本版不可用" instead. A group with no key left is dropped from
/// this list, which is why `Onboarding`, `Language`, `Code generation`,
/// `Shortcuts` and `About` are gone.
pub const GROUPS: &[&str] = &[
    "Gutter",
    "XML support",
    "Editor",
    "Preview",
    "Dialect",
    "Rendering",
    "MyBatis Plus",
    "Advanced",
    "Table Mapping",
    "MyBatis core",
    "List display",
    "CRUD colors",
    // The five `gen.java.*` keys of the table-node file generator: one group so
    // the package and the three roots it governs are read together.
    "SQL → Java",
    "ORM capture",
    "Auto save",
    "Source capture",
    "MCP",
    "Engine",
    "快捷键（只读参考）",
    "未实现（本版）",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Integer,
    String,
    /// A string restricted to the listed values.
    Enum(&'static [&'static str]),
}

impl Kind {
    /// The JSON Schema `type` of the property.
    pub fn json_type(self) -> &'static str {
        match self {
            Kind::Bool => "boolean",
            Kind::Integer => "integer",
            Kind::String | Kind::Enum(_) => "string",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DefaultValue {
    Bool(bool),
    Int(i64),
    Str(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingDef {
    pub key: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub kind: Kind,
    pub default: DefaultValue,
    /// The value is read when providers/injections are created, so a change
    /// only takes effect after reopening the affected files (or the IDE).
    pub needs_restart: bool,
}

/// Every setting this plugin declares, one row per key.
///
/// **Disposition of every key** (wired / merged away / declared unavailable in
/// this build) is the table in §十二 of
/// `docs/开发计划/20261201-2207-T-原版功能对齐与隐藏缺陷清账-开发计划.md`; the
/// `description` on the settings page carries the same fact for the reader who
/// never opens that document. Three rules hold for the whole table:
///
/// 1. A key either changes behaviour or says in its `description` what it does
///    not do in this build. There is no third state ("stored, not wired" with no
///    explanation) — that wording was removed in lane L5.
/// 2. One meaning, one key. The duplicates that shipped earlier are gone:
///    `render.formatSql` (kept `render.formatOnPreview`), `log.formatRestored`
///    (same switch, kept `render.formatOnPreview`), `preview.tablePrefix` (kept
///    `table.prefix`), `dialect.keywordCase` (kept `render.sqlCase`) and the two
///    dialect auto-detection rows (folded into `dialect.mode`).
/// 3. A key whose consumer is another lane is a *helper* here — the security and
///    display keys (`mcp.*`, `log.desensitize`, `log.displayMask`,
///    `logs.crud.*`, `engine.*`) are read through the accessors at the bottom of
///    this file, so the caller never repeats a key string or a default.
///
/// Keys wired through `core::log::ParseOptions` (the capture bridge, the panel
/// and `render-log` all read it): `log.prefix`, `log.paramPrefix`,
/// `log.mixedPrefix`, `log.filterKeywords`, `log.timePrefix`,
/// `log.hibernateEnabled`, `log.hibernateSqlPrefix`, `log.hibernateParamPrefix`
/// and `log.jdbcEnabled`.
pub static DEFINITIONS: [SettingDef; 143] = [
    // Preview -------------------------------------------------------------
    // The reference's preview rows in its page order; `preview.presentation`
    // (lane L48) closes the group as this port's extra. The dialog is the
    // IntelliJ edition's `SqlPreviewDialog`; the tab is the fifth tab of the
    // log panel, which the build shipped before API 1.18 existed. Read on
    // every open, so a change applies to the next preview without a restart.
    SettingDef {
        key: "preview.replaceParams",
        title: "将 ? 占位符替换为实际参数值（可静态求值的变量）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.emptyParamFill",
        title: "空参数填充策略（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["placeholder", "null", "empty_string"]),
        default: DefaultValue::Str("placeholder"),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.verticalPairAnnotation",
        title: "竖向排列时值行尾显示列名标注（-- 列名 配对注释）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.autoFoldEnabled",
        title: "SQL 预览字段较多时自动折叠（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.autoFoldThreshold",
        title: "自动折叠字段数阈值（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Integer,
        default: DefaultValue::Int(10),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.literalParamRecovery",
        title: "日志 SQL 无 ? 占位符时，把字符串字面量识别为可编辑参数（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.presentation",
        title: "预览打开位置",
        group: "Preview",
        kind: Kind::Enum(&["dialog", "tab"]),
        default: DefaultValue::Str("dialog"),
        needs_restart: false,
    },
    // MyBatis-Plus interceptors (C14) ---------------------------------------
    // The reference's interceptor rows in its page order; this port's extras
    // (the logic-delete column, the page values, the preview-time table
    // prefix) follow. The reference derives "is there a logic-delete column"
    // from the entity (`@TableLogic`). This build has no entity at preview
    // time, so the column is a setting and every switch starts off: a
    // simulation that cannot know whether the project uses the interceptor
    // must not rewrite SQL by default. Read on every render, so a change
    // applies to the next preview.
    SettingDef {
        key: "preview.injectLogicDelete",
        title: "逻辑删除实体查询/删除自动追加 `AND deleted = 0`",
        group: "MyBatis Plus",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.logicDeleteValue",
        title: "逻辑删除值",
        group: "MyBatis Plus",
        kind: Kind::String,
        default: DefaultValue::Str("0"),
        needs_restart: false,
    },
    // The wrapper path reads `@TableLogic` off the entity, so it can tell
    // whether the project uses the interceptor; the reference starts it on. It
    // stays off here because this repository cannot see the entity at all — the
    // XML path is the preview that ships, and a switch that is on while nothing
    // reads it is a lie the first Wrapper preview would cash in. Lane L3 turns it
    // on together with the wrapper path's first consumer.
    SettingDef {
        key: "preview.injectEntityLogicDelete",
        title: "实体逻辑删除自动追加（Wrapper 预览）",
        group: "MyBatis Plus",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.injectTenantLine",
        title: "多租户实体查询/更新/删除自动追加 `AND tenant_id = ?`",
        group: "MyBatis Plus",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.tenantColumnName",
        title: "租户列名",
        group: "MyBatis Plus",
        kind: Kind::String,
        default: DefaultValue::Str("tenant_id"),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.tenantColumnDefault",
        title: "租户列默认值",
        group: "MyBatis Plus",
        kind: Kind::String,
        default: DefaultValue::Str("1"),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.injectTenantOnInsert",
        title: "INSERT 时追加租户列（需同时开启租户注入）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.dataPermissionHint",
        title: "显示 DataPermissionInterceptor 运行时差异提示（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.dataPermissionCondition",
        title: "数据权限模拟条件（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.paginationSim",
        title: "模拟分页拦截器（COUNT 查询预览）",
        group: "MyBatis Plus",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.paginationCount",
        title: "附分页 COUNT 查询预览（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.logicDeleteColumn",
        title: "逻辑删除列名",
        group: "MyBatis Plus",
        kind: Kind::String,
        default: DefaultValue::Str("deleted"),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.paginationCurrent",
        title: "页码",
        group: "MyBatis Plus",
        kind: Kind::Integer,
        default: DefaultValue::Int(1),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.paginationSize",
        title: "每页条数",
        group: "MyBatis Plus",
        kind: Kind::Integer,
        default: DefaultValue::Int(10),
        needs_restart: false,
    },
    // Dialect -------------------------------------------------------------
    SettingDef {
        key: "dialect.mode",
        title: "方言模式（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["auto", "manual"]),
        default: DefaultValue::Str("auto"),
        needs_restart: false,
    },
    SettingDef {
        key: "dialect.default",
        title: "数据库方言",
        group: "Dialect",
        kind: Kind::Enum(DIALECTS),
        default: DefaultValue::Str("MySQL"),
        needs_restart: false,
    },
    SettingDef {
        key: "dialect.quoteIdentifiers",
        title: "标识符加引号（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["auto", "always", "never"]),
        default: DefaultValue::Str("auto"),
        needs_restart: false,
    },
    // Advanced group of the SQL Preview page: the reference's last four rows
    // (JdbcTemplate preview, the EXPLAIN switches, the execution timeout).
    // The EXPLAIN switches and the timeout are stored, not wired: this build's
    // Rust preview has no consumer for them yet, and the panel description
    // says so. `preview.embeddedColumnNaming` moved to the Table Name Mapping
    // page, where the reference puts it.
    SettingDef {
        key: "preview.jdbcPreview",
        title: "启用 JdbcTemplate SQL 字符串预览（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.explainStructured",
        title: "预览面板内结构化渲染 EXPLAIN（默认关闭：走原生控制台）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.explainRetention",
        title: "跨会话保留原始 EXPLAIN 计划（默认关闭）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.executionTimeoutSeconds",
        title: "执行超时（秒，0=不限）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Integer,
        default: DefaultValue::Int(30),
        needs_restart: false,
    },
    // Debug timing (S1 of the cold-start gutter plan): a provider/index/boot
    // log switch, off by default. It changes no behaviour — when on it only
    // writes `[mpsv-timing]` lines to the IDE log — so it is not a user-facing
    // feature. Read on every provider call (no restart needed), and the off
    // path runs no formatting and writes nothing.
    SettingDef {
        key: "debug.timing",
        title: "调试：provider 计时日志",
        group: "Advanced",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    // Code generation group of the SQL Preview page. The port has no SQL → Java
    // command, so these three are stored, not wired.
    SettingDef {
        key: "codegen.reverseWrapperFormat",
        title: "SQL 转代码默认 Wrapper 形态（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["auto", "query", "lambda", "wrappers", "mpj_lambda"]),
        default: DefaultValue::Str("auto"),
        needs_restart: false,
    },
    SettingDef {
        key: "codegen.manualEntitySelection",
        title: "自动推断失败时允许手动选择实体类（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "codegen.libraryEntitySweep",
        title: "后台扫描依赖库以反查实体（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    // SQL → Java group (lane `lane/table-crud`): where the Database tool
    // window's "Generate CRUD Files" command puts the three files it creates.
    // Five keys, not three: the package is one name for all three files (this
    // build does not split entity/mapper packages, which would be a guess), and
    // the table prefix is what turns `t_user` into `User`. The package has no
    // default on purpose — an empty package refuses the whole run instead of
    // inventing one. The three directories default to the Maven layout, which
    // is what the plugin's own users have; read on every run, so no restart.
    SettingDef {
        key: "gen.java.package",
        title: "生成源码的包名（空则不生成）",
        group: "SQL → Java",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "gen.java.entityDir",
        title: "实体根目录（相对工程根）",
        group: "SQL → Java",
        kind: Kind::String,
        default: DefaultValue::Str("src/main/java"),
        needs_restart: false,
    },
    SettingDef {
        key: "gen.java.mapperDir",
        title: "Mapper 接口根目录（相对工程根）",
        group: "SQL → Java",
        kind: Kind::String,
        default: DefaultValue::Str("src/main/java"),
        needs_restart: false,
    },
    SettingDef {
        key: "gen.java.mapperXmlDir",
        title: "Mapper XML 根目录（相对工程根）",
        group: "SQL → Java",
        kind: Kind::String,
        default: DefaultValue::Str("src/main/resources/mapper"),
        needs_restart: false,
    },
    SettingDef {
        key: "gen.java.tablePrefix",
        title: "表前缀（推导类名时去掉，如 t_、sys_）",
        group: "SQL → Java",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    // Table Name Mapping page, L-SettingsParity ---------------------------
    // The reference's eight rows in its page order. Entity table-name inference
    // in this port is fixed to camel → snake and the preview only reads
    // `preview.tablePrefix`; every key below is stored, not wired (the panel
    // description says so). `preview.embeddedColumnNaming` lives here, where
    // the reference puts it (it used to sit in this page's Advanced group).
    SettingDef {
        key: "table.prefix",
        title: "添加表前缀",
        group: "Table Mapping",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "table.suffix",
        title: "添加表后缀",
        group: "Table Mapping",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "table.removePrefix",
        title: "移除表名前缀",
        group: "Table Mapping",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "table.removeSuffix",
        title: "移除表名后缀",
        group: "Table Mapping",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "table.ignoredFields",
        title: "忽略字段名（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "table.inferenceStrategy",
        title: "表名推断策略（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["snake", "camel"]),
        default: DefaultValue::Str("snake"),
        needs_restart: false,
    },
    SettingDef {
        key: "table.columnCalibration",
        title: "按数据源校正列名（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "preview.embeddedColumnNaming",
        title: "嵌入列命名（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["auto", "none", "component_path"]),
        default: DefaultValue::Str("auto"),
        needs_restart: false,
    },
    // SQL Log page, L-SettingsParity ---------------------------------------
    // Six groups in the reference's order: MyBatis core, List display, CRUD
    // colors, ORM capture, Auto save, Source capture. `log.prefix`,
    // `log.paramPrefix`, `log.mixedPrefix`, `log.filterKeywords`,
    // `log.timePrefix`, the Hibernate prefixes and the Hibernate / JDBC
    // switches are read by `core::log` through `ParseOptions`; everything the
    // log panel or the auto-save chain owns is stored, not wired here and says
    // so on the page. Inside "MyBatis core" the reference's twenty rows come
    // first and this port's extra parser keys follow; inside "Source capture"
    // the three capture-channel switches the reference owns (interceptor
    // injection, the enhanced-capture toggle, display masking) are declared
    // with the same stored-not-wired boundary.
    SettingDef {
        key: "log.prefix",
        title: "SQL 前缀",
        group: "MyBatis core",
        kind: Kind::String,
        default: DefaultValue::Str("Preparing:"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.paramPrefix",
        title: "参数前缀",
        group: "MyBatis core",
        kind: Kind::String,
        default: DefaultValue::Str("Parameters:"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.mixedPrefix",
        title: "启用混合前缀",
        group: "MyBatis core",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoCaptureOnStart",
        title: "工程运行时自动开始监听",
        group: "MyBatis core",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoOpenOnCapture",
        title: "发现 SQL 时自动打开日志窗口（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoOpenYield",
        title: "自动展开时让位给正在使用的面板（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.stopOnWindowClose",
        title: "关闭工具窗口时停止监听（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.timestampEnabled",
        title: "列表显示捕获时间戳",
        group: "List display",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.timestampFormat",
        title: "时间戳格式",
        group: "List display",
        kind: Kind::String,
        default: DefaultValue::Str("yyyy-MM-dd HH:mm:ss"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.timestampSource",
        title: "时间来源",
        group: "List display",
        kind: Kind::Enum(&["log", "capture"]),
        default: DefaultValue::Str("log"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.filterKeywords",
        title: "过滤包含关键字的 SQL",
        group: "MyBatis core",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "log.dedupeWindowMs",
        title: "去重窗口（毫秒）",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(60_000),
        needs_restart: false,
    },
    SettingDef {
        key: "log.maxSqlLength",
        title: "最大解析长度",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(20000),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.pageSize",
        title: "SQL 日志最大条数",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(200),
        needs_restart: false,
    },
    SettingDef {
        key: "log.timePrefix",
        title: "执行耗时前缀",
        group: "MyBatis core",
        kind: Kind::String,
        default: DefaultValue::Str("Time:"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.slowThresholdMs",
        title: "慢查询阈值（毫秒）",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(1000),
        needs_restart: false,
    },
    SettingDef {
        key: "log.showDuration",
        title: "显示执行耗时",
        group: "MyBatis core",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.showMethodName",
        title: "在来源位置后显示类名与方法名（类名#方法名）",
        group: "List display",
        kind: Kind::Bool,
        // Off, like the reference (`showMethodInLogList`, `PluginSettings.kt:465`).
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.dedupe",
        title: "移除重复的 SQL",
        group: "MyBatis core",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.nPlusOneThreshold",
        title: "N+1 阈值",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(5),
        needs_restart: false,
    },
    SettingDef {
        key: "log.ignoreParamsInDedupe",
        title: "去重时忽略参数值",
        group: "MyBatis core",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.refreshIntervalMs",
        title: "刷新间隔（毫秒）",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(250),
        needs_restart: false,
    },
    SettingDef {
        key: "log.timestampOffsetMinutes",
        title: "时间戳时区偏移（分钟，东为正）",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(0),
        needs_restart: false,
    },
    SettingDef {
        key: "log.showRawLine",
        title: "无法完整解析时显示原始行",
        group: "MyBatis core",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "capture.port",
        title: "Java agent 捕获端口",
        group: "MyBatis core",
        kind: Kind::Integer,
        default: DefaultValue::Int(17890),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.displayMode",
        title: "SQL 显示模式",
        group: "List display",
        kind: Kind::Enum(&["single", "keyword_wrap", "formatted"]),
        default: DefaultValue::Str("keyword_wrap"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.dataSourceBadgeDetail",
        title: "数据源角标显示完整上下文（库名@主机:端口）",
        group: "List display",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.crud.style",
        title: "标记样式",
        group: "CRUD colors",
        kind: Kind::Enum(&["bar", "background", "off"]),
        default: DefaultValue::Str("bar"),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.crud.select",
        title: "SELECT 颜色",
        group: "CRUD colors",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.crud.insert",
        title: "INSERT 颜色",
        group: "CRUD colors",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.crud.update",
        title: "UPDATE 颜色",
        group: "CRUD colors",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "logs.crud.delete",
        title: "DELETE 颜色",
        group: "CRUD colors",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "log.hibernateEnabled",
        title: "启用 Hibernate/JPA 日志捕获",
        group: "ORM capture",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.hibernateSqlPrefix",
        title: "Hibernate SQL 前缀",
        group: "ORM capture",
        kind: Kind::String,
        default: DefaultValue::Str("Hibernate:"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.hibernateParamPrefix",
        title: "Hibernate 参数前缀",
        group: "ORM capture",
        kind: Kind::String,
        default: DefaultValue::Str("binding parameter"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.jdbcEnabled",
        title: "启用 Spring JdbcTemplate 日志捕获",
        group: "ORM capture",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.shardingSphereEnabled",
        title: "启用 ShardingSphere 日志捕获",
        group: "ORM capture",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoSaveEnabled",
        title: "自动保存历史 SQL",
        group: "Auto save",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoSavePath",
        title: "保存目录（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoSaveFileNamePattern",
        title: "文件名模板",
        group: "Auto save",
        kind: Kind::String,
        default: DefaultValue::Str("sql-history-$yyyy-MM-dd$.sql"),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoSaveMaxFiles",
        title: "历史文件保留上限",
        group: "Auto save",
        kind: Kind::Integer,
        default: DefaultValue::Int(30),
        needs_restart: false,
    },
    SettingDef {
        key: "log.autoInjectInterceptor",
        title: "自动注入源码捕获拦截器（推荐使用增强捕获）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.enhancedCapture",
        title: "增强捕获（agent 字节码通道，失败自动回落）",
        group: "Source capture",
        kind: Kind::Bool,
        // Defaults to on, like the reference (`PluginSettings.enhancedCaptureEnabled
        // = true`). The *effective* channel is `stored && net:127.0.0.1 granted`;
        // without the grant the panel says so instead of claiming the channel is up.
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "log.desensitize",
        title: "采集时脱敏（对疑似敏感形态打码）",
        group: "Source capture",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.displayMask",
        title: "展示与导出脱敏（敏感字面量打码）",
        group: "Source capture",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "log.stackMaxFrames",
        title: "调用栈快照帧数（12~64）",
        group: "Source capture",
        kind: Kind::Integer,
        default: DefaultValue::Int(24),
        needs_restart: false,
    },
    SettingDef {
        key: "log.sourceFrameSkipPrefixes",
        title: "源码捕获帧过滤前缀（一行一个）",
        group: "Source capture",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "log.sourceFrameBizJarPrefixes",
        title: "JAR 业务帧包名前缀（一行一个）",
        group: "Source capture",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    // Rendering -----------------------------------------------------------
    SettingDef {
        key: "render.paramsSeparator",
        title: "参数分隔符",
        group: "Rendering",
        kind: Kind::String,
        default: DefaultValue::Str(", "),
        needs_restart: false,
    },
    SettingDef {
        key: "render.sqlCase",
        title: "渲染 SQL 大小写",
        group: "Rendering",
        kind: Kind::Enum(&["upper", "lower"]),
        default: DefaultValue::Str("upper"),
        needs_restart: false,
    },
    SettingDef {
        key: "render.dateFormat",
        title: "日期格式（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::String,
        default: DefaultValue::Str("yyyy-MM-dd HH:mm:ss"),
        needs_restart: false,
    },
    SettingDef {
        key: "render.showConfidence",
        title: "显示置信度",
        group: "Rendering",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "render.formatOnPreview",
        title: "预览时格式化还原 SQL",
        group: "Rendering",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "render.indentWidth",
        title: "缩进宽度",
        group: "Rendering",
        kind: Kind::Integer,
        default: DefaultValue::Int(4),
        needs_restart: false,
    },
    SettingDef {
        key: "render.truncateSql",
        title: "预览截断（字符）",
        group: "Rendering",
        kind: Kind::Integer,
        default: DefaultValue::Int(180),
        needs_restart: false,
    },
    SettingDef {
        key: "render.exportFormat",
        title: "导出格式（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["sql", "json"]),
        default: DefaultValue::Str("sql"),
        needs_restart: false,
    },
    // Navigation and injection -------------------------------------------
    // `nav.showLineMarkers` is the gutter master switch (the host reads it while
    // indexing the document's markers); the six source-group switches below sit
    // under it in the reference and are stored here for parity. This build only
    // produces mapper XML icons, so every group but `ui.gutter.mapperXml` is
    // stored, not wired.
    SettingDef {
        key: "nav.enabled",
        title: "Mapper 与 XML 双向跳转",
        group: "XML support",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "nav.showLineMarkers",
        title: "在代码左侧显示预览 SQL 图标",
        group: "Gutter",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "nav.localMarkers",
        title: "本地绘制跳转图标（不等对端索引）",
        group: "Gutter",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "injections.enabled",
        title: "mapper XML 内嵌 SQL 注入",
        group: "XML support",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "injections.language",
        title: "注入语言 ID",
        group: "XML support",
        kind: Kind::String,
        default: DefaultValue::Str("sql"),
        needs_restart: true,
    },
    SettingDef {
        key: "inlay.enabled",
        title: "内联提示",
        group: "Editor",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "inlay.insertColumns",
        title: "显示 INSERT 目标列",
        group: "Editor",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "diagnostics.enabled",
        title: "诊断",
        group: "Editor",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: true,
    },
    SettingDef {
        key: "diagnostics.unknownColumn",
        title: "报告未知列",
        group: "Editor",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "diagnostics.dialectQuotes",
        title: "报告方言引号不匹配",
        group: "Editor",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    // Gutter source groups, navigation yield, XML support, editor switches,
    // onboarding tips and the interface language (L-SettingsParity, UI and
    // Actions page). The capability behind most of these does not exist in this
    // port yet, so the schema declares them (UI parity with the IntelliJ
    // edition) and the panel description says so; the final report lists them.
    SettingDef {
        key: "ui.gutter.mapperXml",
        title: "mapper XML 语句",
        group: "Gutter",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.gutter.annotation",
        title: "注解 SQL（@Select 族）",
        group: "Gutter",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.gutter.jpaHql",
        title: "JPA / HQL 族（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.gutter.jdbc",
        title: "JdbcTemplate 字符串 SQL（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.gutter.inlineFallback",
        title: "通用 XML 内嵌兜底（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.gutter.wrapperChain",
        title: "Wrapper 链 / 方法名字符串 SQL",
        group: "Gutter",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.mapperNavYield",
        title: "与同类 MyBatis 导航插件共存时让出 XML 与 Mapper 跳转图标（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.xmlInlineSql",
        title: "识别通用 XML 内嵌 SQL（叶子标签文本/CDATA）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.ibatisXml",
        title: "预览 iBatis 2.x sqlMap 语句（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: true,
    },
    SettingDef {
        key: "ui.consolePrepMode",
        title: "执行控制台（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["lazy", "lazy_silent", "eager"]),
        default: DefaultValue::Str("lazy"),
        needs_restart: false,
    },
    SettingDef {
        key: "ui.pagesXmlSourceMode",
        title: "自研框架数据源语言（HQL/SQL）（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["auto", "sql", "hql"]),
        default: DefaultValue::Str("auto"),
        needs_restart: false,
    },
    SettingDef {
        key: "ui.joinDiagramNative",
        title: "使用 IDE 原生图框架渲染 JOIN 图（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "ui.onboardingAnchorTip",
        title: "首次检测到可预览的 SQL 代码时显示一次性引导通知（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "ui.dialectTip",
        title: "SQL 方言无法确定时显示一次性提示（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "ui.firstCaptureGuide",
        title: "首次捕获 SQL 时显示一次性提示（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "ui.language",
        title: "界面语言（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["auto", "zh", "en"]),
        default: DefaultValue::Str("auto"),
        needs_restart: true,
    },
    // Shortcuts / Table Mapping / MCP / About ------------------------------
    // The reference keeps these as four settings pages of its own. This build
    // declares the pages (manifest order 50/45/40/30/20/15/10) and carries the
    // keys the IDE can render; keymaps stay in IDE Keymap, which is why the
    // shortcut row is a read-only reminder rather than a recorder.
    // Shortcuts stay in IDE Keymap: the platform has no key-recording API, so
    // these rows carry the reference's default keys as read-only text.
    SettingDef {
        key: "shortcuts.preview",
        title: "预览 SQL 快捷键（只读参考）",
        group: "快捷键（只读参考）",
        kind: Kind::String,
        default: DefaultValue::Str("Alt+Shift+Q"),
        needs_restart: false,
    },
    SettingDef {
        key: "shortcuts.sqlToJava",
        title: "SQL→Java 快捷键（只读参考）",
        group: "快捷键（只读参考）",
        kind: Kind::String,
        default: DefaultValue::Str("Alt+Shift+J"),
        needs_restart: false,
    },
    SettingDef {
        key: "shortcuts.explain",
        title: "EXPLAIN 快捷键（只读参考）",
        group: "快捷键（只读参考）",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "shortcuts.count",
        title: "COUNT 快捷键（只读参考）",
        group: "快捷键（只读参考）",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "shortcuts.sample",
        title: "抽样 10 行 快捷键（只读参考）",
        group: "快捷键（只读参考）",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    // MCP Tools page, L-SettingsParity -------------------------------------
    // The reference pages each of its tools with a checkbox; the platform
    // schema has no checkbox list here, so the disabled set is one comma
    // separated string. Nothing in this port reads the three keys yet.
    SettingDef {
        key: "mcp.enabled",
        title: "启用 SQL Visualizer MCP 工具",
        group: "MCP",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "mcp.mask",
        title: "MCP 输出脱敏（敏感字面量打码）",
        group: "MCP",
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        needs_restart: false,
    },
    SettingDef {
        key: "mcp.disabledTools",
        title: "禁用的 MCP 工具",
        group: "MCP",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    // About page, L-SettingsParity ----------------------------------------
    // One read-only identity row: the plugin version plus the digest of the
    // pinned engine jar (the two committed facts that identify a build). The
    // reference's update channel is not shipped here — the schema has no
    // disabled control and a live dropdown would lie, so the row is gone and
    // the description says the channel is not open yet. The page's two
    // buttons (clear the runtime caches, read the per-build MPV-Build stamp)
    // are settings-page actions running the `cache-clear` and `build-info`
    // commands, not settings.
    SettingDef {
        key: "about.buildNumber",
        title: "内部构建号 (MPV-Build)（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::String,
        default: DefaultValue::Str(
            "2026.12.17 · engine 0.1.0 · sha256 b9af1046713a62971e868c2a554d135db602201e0fbc01d51a24dd16446c1b2e",
        ),
        needs_restart: false,
    },
    // Engine --------------------------------------------------------------
    SettingDef {
        key: "engine.downloadUrl",
        title: "引擎下载地址",
        group: "Engine",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "engine.autoDownload",
        title: "首次使用时下载引擎",
        group: "Engine",
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        needs_restart: false,
    },
    SettingDef {
        key: "engine.degradePolicy",
        title: "引擎不可用时的处理（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Enum(&["text-only", "prompt"]),
        default: DefaultValue::Str("text-only"),
        needs_restart: false,
    },
    SettingDef {
        key: "engine.startupTimeoutMs",
        title: "引擎启动超时（毫秒）",
        group: "Engine",
        kind: Kind::Integer,
        default: DefaultValue::Int(5000),
        needs_restart: false,
    },
    SettingDef {
        key: "engine.requestTimeoutMs",
        title: "引擎请求超时（毫秒）",
        group: "Engine",
        kind: Kind::Integer,
        default: DefaultValue::Int(30000),
        needs_restart: false,
    },
    SettingDef {
        key: "engine.javaPath",
        title: "Java 可执行文件",
        group: "Engine",
        kind: Kind::String,
        default: DefaultValue::Str(""),
        needs_restart: false,
    },
    SettingDef {
        key: "engine.maxRestarts",
        title: "降级前的引擎重启次数（本版不可用）",
        group: "未实现（本版）",
        kind: Kind::Integer,
        default: DefaultValue::Int(3),
        needs_restart: false,
    },
];

/// All settings in page order.
pub fn definitions() -> &'static [SettingDef] {
    &DEFINITIONS
}

/// The definition of `key`, if it exists.
pub fn definition(key: &str) -> Option<&'static SettingDef> {
    DEFINITIONS.iter().find(|def| def.key == key)
}

/// A boolean setting, or `default` when unset / not a boolean.
pub fn get_bool(key: &str, default: bool) -> bool {
    host::setting_bool(key).unwrap_or(default)
}

/// A string setting, or `default` when unset / not a string.
pub fn get_string(key: &str, default: &str) -> String {
    host::setting_string(key).unwrap_or_else(|| default.to_string())
}

/// An integer setting, or `default` when unset / not a number.
pub fn get_i64(key: &str, default: i64) -> i64 {
    host::setting_number(key)
        .map(|value| value as i64)
        .unwrap_or(default)
}

/// A boolean setting with the value [`DEFINITIONS`] declares as its default.
///
/// The accessors above need the caller to repeat the default, which is how a
/// stored value and the generated settings page can drift apart. These three
/// read the default off the definition, so there is one source of truth.
pub fn bool_setting(key: &str) -> bool {
    let default = match definition(key).map(|def| def.default) {
        Some(DefaultValue::Bool(value)) => value,
        _ => false,
    };
    get_bool(key, default)
}

/// A string setting with the declared default (empty when the key is unknown).
pub fn string_setting(key: &str) -> String {
    let default = match definition(key).map(|def| def.default) {
        Some(DefaultValue::Str(value)) => value,
        _ => "",
    };
    get_string(key, default)
}

/// An integer setting with the declared default (0 when the key is unknown).
pub fn integer_setting(key: &str) -> i64 {
    let default = match definition(key).map(|def| def.default) {
        Some(DefaultValue::Int(value)) => value,
        _ => 0,
    };
    get_i64(key, default)
}

/// Where `generate-crud-files` puts the files it creates, and under what name.
///
/// One snapshot for one run: the five keys are read once so a settings change
/// halfway through a multi-table selection cannot write the first table's
/// entity and the second table's mapper to different roots. `package` is empty
/// until the user fills it in, and the generator refuses the whole run in that
/// case rather than inventing a package name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaGen {
    /// `gen.java.package` — the Java package of the entity and the mapper.
    pub package: String,
    /// `gen.java.entityDir` — project-relative root of the entity file.
    pub entity_dir: String,
    /// `gen.java.mapperDir` — project-relative root of the mapper interface.
    pub mapper_dir: String,
    /// `gen.java.mapperXmlDir` — project-relative root of the mapper XML.
    pub mapper_xml_dir: String,
    /// `gen.java.tablePrefix` — dropped from a table name before it becomes a
    /// class name (`t_user` → `User`); empty means "use the whole name".
    pub table_prefix: String,
}

/// [`JavaGen`] as the five `gen.java.*` keys currently read.
pub fn java_gen() -> JavaGen {
    JavaGen {
        package: string_setting("gen.java.package"),
        entity_dir: string_setting("gen.java.entityDir"),
        mapper_dir: string_setting("gen.java.mapperDir"),
        mapper_xml_dir: string_setting("gen.java.mapperXmlDir"),
        table_prefix: string_setting("gen.java.tablePrefix"),
    }
}

/// The log parser options the panel, the capture bridge and `render-log` share,
/// derived from the SQL Log page.
///
/// One function for all three paths: they used to carry two copies (the bridge's
/// full set and the panel's older subset), and a settings change that reached
/// one but not the other made the panel and the command disagree about the same
/// file. The bridge and the panel now delegate here.
///
/// The values come from [`host::setting`], i.e. the host's own resolution order
/// (project over global over the schema default). Which layer answered is
/// [`scope_of`]'s question, asked only where the answer is shown to the user —
/// this function stays a plain read, because it runs once per parse.
pub fn log_parse_options() -> crate::core::log::ParseOptions {
    let window = integer_setting("log.dedupeWindowMs");
    crate::core::log::ParseOptions {
        slow_threshold_ms: get_i64("log.slowThresholdMs", 1000).max(0) as f64,
        n_plus_one_threshold: get_i64("log.nPlusOneThreshold", 5).max(2) as usize,
        ignore_params_in_dedupe: get_bool("log.ignoreParamsInDedupe", false),
        dedupe_window_ms: (window > 0).then_some(window),
        max_sql_len: get_i64("log.maxSqlLength", 20_000).max(256) as usize,
        timestamp_offset_minutes: get_i64("log.timestampOffsetMinutes", 0) as i32,
        sql_prefix: string_setting("log.prefix"),
        param_prefix: string_setting("log.paramPrefix"),
        mixed_prefix: bool_setting("log.mixedPrefix"),
        filter_keywords: string_setting("log.filterKeywords")
            .split(';')
            .map(str::trim)
            .filter(|keyword| !keyword.is_empty())
            .map(str::to_string)
            .collect(),
        time_prefix: string_setting("log.timePrefix"),
        hibernate_enabled: bool_setting("log.hibernateEnabled"),
        hibernate_sql_prefix: string_setting("log.hibernateSqlPrefix"),
        hibernate_param_prefix: string_setting("log.hibernateParamPrefix"),
        jdbc_enabled: bool_setting("log.jdbcEnabled"),
        // Lane mw-divergences wired this key: the ShardingSphere family exists
        // now (`core::log::shardingsphere`), so the switch gates something — the
        // settings row and its locales were moved out of "未实现（本版）" in the
        // same P1 change set.
        shardingsphere_enabled: bool_setting("log.shardingSphereEnabled"),
        ..crate::core::log::ParseOptions::default()
    }
}

// ---------------------------------------------------------------------------
// Setting scope (project over global over default)
// ---------------------------------------------------------------------------
//
// The host resolves the value for us — `host::setting` is documented as "the
// user's value (project over global) or the schema's default" — but it does not
// say *which* layer answered, and the settings window reopens on `Global`. That
// gap is what the 2026-12-05 acceptance hit twice: the page showed `Preparing:`
// (global) while the plugin ran on `Preparing2:` (project override), and the
// same illusion looked like "`logs.pageSize` failed to persist". The value in
// force was right both times; only its source was invisible.
//
// So this section answers one question the platform API does not: where did the
// value come from? It reads the project layer itself — `project.read` is a
// required capability of this plugin and the file lives inside the project, so
// no new grant is involved and `%APPDATA%` is never touched.

/// The plugin id `plugin.toml` declares. Plugin values live under it in the
/// project settings file, so the scope probe has to name the same string.
pub const PLUGIN_ID: &str = "songrenshuo.mybatis-sql-visualizer";

/// The project layer of the host's settings store (`<project>/.openidea/settings.toml`).
///
/// The global layer is `<app-config>/settings.toml`, outside the project: reading
/// it would need an absolute `fs.read:<dir>` grant this plugin deliberately does
/// not declare (`docs/registration/C-preview.md`), and the host already resolved
/// it for us.
pub const PROJECT_SETTINGS_FILE: &str = ".openidea/settings.toml";

/// Where a setting's value in force came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The project's own `settings.toml` carries the key (and the host took it).
    Project,
    /// The global `settings.toml` carries a non-default value.
    Global,
    /// Nobody stored it: the schema default is in force.
    Default,
}

impl Scope {
    /// Stable lower-case name for the panel state and the commands.
    pub fn token(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
            Self::Default => "default",
        }
    }
}

/// Where `key`'s value in force comes from: project → global → default.
///
/// The project layer only wins when the host actually took its value, i.e. when
/// the JSON in the file equals what [`host::setting`] returned. A project value
/// the host rejected (wrong type, out of range — `SettingSchema::accepts`
/// filters those silently) therefore never gets labelled `Project`: the label
/// always describes the value the plugin really runs on.
///
/// A host call plus one project-file read, so callers keep it off per-row and
/// per-parse paths — the two call sites are the empty-state notice and the
/// truncation segment.
pub fn scope_of(key: &str) -> Scope {
    let effective = host::setting(key);
    if let Some(project) = project_layer_json(key)
        && effective.as_deref() == Some(project.as_str())
    {
        return Scope::Project;
    }
    match effective {
        None => Scope::Default,
        Some(value) if default_json(key).as_deref() == Some(value.as_str()) => Scope::Default,
        Some(_) => Scope::Global,
    }
}

/// The schema default of `key` as the JSON text [`host::setting`] returns.
fn default_json(key: &str) -> Option<String> {
    match definition(key)?.default {
        DefaultValue::Bool(value) => Some(value.to_string()),
        DefaultValue::Int(value) => Some(value.to_string()),
        DefaultValue::Str(value) => serde_json::to_string(value).ok(),
    }
}

/// `key`'s value in the project's own settings file, as JSON text, or `None`
/// when the project layer does not carry it (or cannot be read at all).
fn project_layer_json(key: &str) -> Option<String> {
    let project = host::invoking_project()?;
    let text = project.read_file(PROJECT_SETTINGS_FILE).ok()?;
    project_toml_json(&text, PLUGIN_ID, key)
}

/// The value of `key` under plugin `plugin` in a project `settings.toml`, as the
/// JSON text [`host::setting`] would return for it.
///
/// Hand-written on purpose: the crate has no TOML dependency, and the only
/// question here is "does the project layer carry this key, and with what
/// value". Two shapes the host writes are recognised — the one-line inline table
/// `plugins = { "id" = { "key" = value } }` (what the desktop app writes today)
/// and the table header `[plugins."id"]` followed by `"key" = value` — plus the
/// dotted form `plugins."id"."key" = value`, which the header branch also covers.
/// Anything else (arrays, dates, nested tables, a value this build cannot read)
/// yields `None`, which the caller reads as "not from the project". Being wrong
/// in that direction is safe: the label then falls back to global/default
/// instead of claiming an override that may not be in force.
pub(crate) fn project_toml_json(text: &str, plugin: &str, key: &str) -> Option<String> {
    let region = plugin_region(text, plugin)?;
    let quoted = format!("\"{key}\"");
    let mut from = 0;
    while let Some(at) = region[from..].find(&quoted) {
        let end = from + at + quoted.len();
        from = end;
        let after = region[end..].trim_start_matches([' ', '\t']);
        let Some(after) = after.strip_prefix('=') else {
            continue;
        };
        return scalar_json(after.trim_start_matches([' ', '\t']));
    }
    None
}

/// The part of `text` that belongs to plugin `plugin` in the `[plugins]` table.
fn plugin_region<'a>(text: &'a str, plugin: &str) -> Option<&'a str> {
    let quoted = format!("\"{plugin}\"");
    let mut from = 0;
    while let Some(at) = text[from..].find(&quoted) {
        let start = from + at;
        let end = start + quoted.len();
        from = end;
        let after = &text[end..];
        // `plugins = { "id" = { … } }`: the id's value is an inline table.
        let value = after.trim_start_matches([' ', '\t']);
        if let Some(value) = value.strip_prefix('=') {
            let value = value.trim_start_matches([' ', '\t']);
            if let Some(body) = value.strip_prefix('{') {
                return balanced(body);
            }
        }
        // `[plugins."id"]` / `plugins."id"."key" = …`: the id is part of a path.
        let before = text[..start].trim_end_matches([' ', '\t']);
        if before.ends_with('.') || before.ends_with('[') {
            return Some(&after[..table_end(after)]);
        }
    }
    None
}

/// The inner text of an inline table whose opening brace was already consumed.
fn balanced(after_open: &str) -> Option<&str> {
    let bytes = after_open.as_bytes();
    let mut depth = 1usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = skip_string(after_open, i)?;
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&after_open[..i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Byte index just after the string that opens at `open` (`text[open] == '"'`).
fn skip_string(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Where the table that starts at `rest` ends: the next line that opens a new
/// table (`[`), or the end of the text.
fn table_end(rest: &str) -> usize {
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        // The first line belongs to the header that named the plugin.
        if offset > 0 && line.trim_start().starts_with('[') {
            return offset;
        }
        offset += line.len();
    }
    rest.len()
}

/// A TOML scalar as JSON text: `true` / `false` / a number stay as they are, a
/// basic string is unescaped and re-quoted. Everything else is `None`.
fn scalar_json(value: &str) -> Option<String> {
    if value.starts_with('"') {
        let close = skip_string(value, 0)?;
        let inner = unescape_toml(&value[1..close - 1]);
        return serde_json::to_string(&inner).ok();
    }
    let end = value.find([',', '}', '\n', '#']).unwrap_or(value.len());
    let token = value[..end].trim();
    match serde_json::from_str::<serde_json::Value>(token) {
        Ok(serde_json::Value::Bool(_)) | Ok(serde_json::Value::Number(_)) => {
            Some(token.to_string())
        }
        _ => None,
    }
}

/// The escapes a settings value can carry (`\` `"` `\n` `\r` `\t`); anything
/// else keeps its backslash, which is what TOML's own rules would reject anyway.
fn unescape_toml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Lane contracts (plan §11.2)
// ---------------------------------------------------------------------------
//
// The functions below are the *only* way another lane reads these keys: the key
// string, its default and its clamp live here, so a caller cannot drift from the
// settings page. Every one of them is a plain read — no state, no caching — so a
// changed value applies to the next render/push.

/// True when the plugin's MCP tools may be exposed at all (`mcp.enabled`).
///
/// The consumer lives in `src/mcp/**` (lane L7): it is expected to refuse
/// `tools/call` (and hide the tools from `tools/list`) when this is false.
pub fn mcp_enabled() -> bool {
    bool_setting("mcp.enabled")
}

/// The tool names `mcp.disabledTools` switches off, comma separated.
///
/// Whitespace around an entry is dropped and empty entries are skipped, so
/// `" sqlv_explain , ,sqlv_render_logs "` yields two names. A name that is not
/// one of the twelve declared tools is kept in the list on purpose: the consumer
/// matches by name and ignores what it does not know, which is what lets a user
/// pre-block a tool a newer build adds.
pub fn mcp_disabled_tools() -> Vec<String> {
    string_setting("mcp.disabledTools")
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// The twelve tool names this build declares, read from the contract the MCP
/// lane publishes (`contracts/mcp/tools.json`) rather than copied into the
/// plugin: a rename there has to break this list, not a stale constant.
pub fn mcp_declared_tools() -> Vec<String> {
    const CONTRACT: &str = include_str!("../contracts/mcp/tools.json");
    let parsed: serde_json::Value = match serde_json::from_str(CONTRACT) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    parsed["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The names in `mcp.disabledTools` that are **not** one of the declared tools
/// (B-48).
///
/// A hand-typed comma list is easy to get wrong, and a typo used to be silent:
/// the name matched nothing, the tool stayed enabled, and the page said nothing.
/// The list is still kept whole by [`mcp_disabled_tools`] (a name a newer build
/// adds must survive), so this is the answer to "did the user mistype
/// something", for the consumer that can say so.
pub fn mcp_unknown_disabled_tools() -> Vec<String> {
    let declared = mcp_declared_tools();
    mcp_disabled_tools()
        .into_iter()
        .filter(|name| !declared.iter().any(|tool| tool == name))
        .collect()
}

/// True when any of the three masking switches is on.
///
/// One intent, three rows on two pages: `mcp.mask` (MCP output),
/// `log.desensitize` (capture) and `log.displayMask` (panel and export). A user
/// who turns on "脱敏" means all of them, so a single helper answers for the
/// whole plugin instead of each path inventing its own combination.
pub fn mask_enabled() -> bool {
    bool_setting("mcp.mask") || bool_setting("log.desensitize") || bool_setting("log.displayMask")
}

/// Masks the sensitive shapes in `input` as `***`.
///
/// Pure: no settings read, no allocation beyond the output string, so it is the
/// same function the MCP output filter, the panel and `render-log` call.
///
/// Masked shapes — deliberately few and conservative, because a false positive
/// costs a debugging detail while a false negative leaks a real value:
/// - a run of **11 or more digits** (mainland mobile numbers, 15/18-digit ID
///   numbers, bank cards), with a single `-` or space allowed between digit
///   groups so `138-1234-5678` is caught,
/// - the `x`/`X` check digit that ends an 18-digit ID number, so the masked
///   result is `***` rather than `***X`,
/// - an e-mail address (`name@host.tld`).
///
/// Everything else — identifiers, ordinary text, SQL keywords, single digits,
/// numbers shorter than 11 digits — is returned unchanged.
pub fn mask_text(input: &str) -> String {
    /// Masked replacement for every hit.
    const MASK: &str = "***";
    /// A digit run this long is one of the sensitive shapes.
    const MIN_DIGITS: usize = 11;

    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < chars.len() {
        // Digits first: an address character run is scanned below and digits are
        // address characters, so testing for an e-mail first would swallow every
        // number before the digit count could reject or mask it.
        if chars[index].is_ascii_digit() {
            let mut digits = 0usize;
            let start = index;
            while index < chars.len() {
                if chars[index].is_ascii_digit() {
                    digits += 1;
                    index += 1;
                } else if matches!(chars[index], '-' | ' ')
                    && chars.get(index + 1).is_some_and(char::is_ascii_digit)
                {
                    // Separator inside a grouped number: keep scanning, do not
                    // count it as a digit.
                    index += 1;
                } else {
                    break;
                }
            }
            if digits >= MIN_DIGITS {
                // An 18-digit ID number ends in a letter check digit.
                if chars.get(index).is_some_and(|c| matches!(c, 'x' | 'X')) {
                    index += 1;
                }
                out.push_str(MASK);
            } else {
                out.extend(&chars[start..index]);
            }
            continue;
        }
        // An e-mail address: a token of address characters containing `@`,
        // with a dot after it.
        if is_email_char(chars[index]) {
            let start = index;
            while index < chars.len() && is_email_char(chars[index]) {
                index += 1;
            }
            let token: String = chars[start..index].iter().collect();
            if is_email(&token) {
                out.push_str(MASK);
            } else {
                out.push_str(&token);
            }
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// Characters an e-mail address is made of, for the masker's scan.
fn is_email_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '@')
}

/// True when `token` has the shape `local@host.tld`.
fn is_email(token: &str) -> bool {
    let Some((local, domain)) = token.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
}

/// The truncation budget for a statement in a list (`render.truncateSql`).
///
/// Characters, not bytes; clamped to 10..=100000 so a stored 0 or a negative
/// number cannot hide every row and a huge value cannot defeat the purpose.
/// The default (180) is the one the reference ships.
pub fn truncate_chars() -> usize {
    integer_setting("render.truncateSql").clamp(10, 100_000) as usize
}

/// The four CRUD colours the log list marks rows with (`logs.crud.*`).
///
/// A field is a CSS colour: `#RRGGBB` when the user set one, otherwise the IDE
/// theme variable the panel has always used. Anything that is not a plain
/// hex colour falls back to the theme variable — the value ends up in a `style`
/// attribute, so a stricter shape is also the safe one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrudColors {
    pub select: String,
    pub insert: String,
    pub update: String,
    pub delete: String,
}

impl CrudColors {
    /// The colour for a SQL token, or an empty string when this build has no
    /// row of its own for it (`CREATE` / `DROP` / `other` keep the panel's
    /// theme colour).
    pub fn for_type(&self, sql_type: &str) -> &str {
        match sql_type {
            "select" => &self.select,
            "insert" => &self.insert,
            "update" => &self.update,
            "delete" => &self.delete,
            _ => "",
        }
    }
}

/// The log list's CRUD colours (`logs.crud.select/insert/update/delete`).
pub fn crud_colors() -> CrudColors {
    CrudColors {
        select: color_setting("logs.crud.select", "var(--openidea-link)"),
        insert: color_setting("logs.crud.insert", "var(--openidea-success)"),
        update: color_setting("logs.crud.update", "var(--openidea-warning)"),
        delete: color_setting("logs.crud.delete", "var(--openidea-danger)"),
    }
}

/// A `#RRGGBB` / `#RGB` colour setting, or `fallback` for anything else.
fn color_setting(key: &str, fallback: &str) -> String {
    let stored = string_setting(key);
    let value = stored.trim();
    if let Some(hex) = value.strip_prefix('#')
        && matches!(hex.len(), 3 | 6)
        && hex.chars().all(|c| c.is_ascii_hexdigit())
    {
        return value.to_string();
    }
    fallback.to_string()
}

/// The engine timeouts and restart budget (`engine.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineTimeouts {
    /// Handshake budget for a cold start, milliseconds.
    pub startup_ms: u32,
    /// Per-request budget, milliseconds.
    pub request_ms: u32,
    /// Restarts before the chain degrades to text mode.
    pub max_restarts: u32,
}

/// The engine timeouts, clamped to 500..=600000 ms and 0..=20 restarts.
///
/// Consumer: `sidecar::lifecycle` (lane L7 owns the production caller — the
/// engine chain has none yet, see the plan's D-01).
pub fn engine_timeouts() -> EngineTimeouts {
    EngineTimeouts {
        startup_ms: integer_setting("engine.startupTimeoutMs").clamp(500, 600_000) as u32,
        request_ms: integer_setting("engine.requestTimeoutMs").clamp(500, 600_000) as u32,
        max_restarts: integer_setting("engine.maxRestarts").clamp(0, 20) as u32,
    }
}

/// `logs.pageSize`: the one entry budget for the panel, the capture bridge and
/// `render-log`.
///
/// Those three used to clamp the same key three different ways (50/5 000,
/// 50/5 000 and 50/100 000), so one stored value meant three different answers.
/// The range here is the schema's: 1..=20000.
pub fn page_size() -> usize {
    integer_setting("logs.pageSize").clamp(1, 20_000) as usize
}

/// `render.paramsSeparator`: what goes between two parameter values.
///
/// An empty value falls back to `", "` instead of gluing the values together.
pub fn params_separator() -> String {
    let value = string_setting("render.paramsSeparator");
    if value.is_empty() {
        ", ".to_string()
    } else {
        value
    }
}

/// `render.showConfidence`: whether a render's confidence badge is shown.
pub fn show_confidence() -> bool {
    bool_setting("render.showConfidence")
}

/// `log.showRawLine`: whether an unparsed statement's original line is shown.
pub fn show_raw_line() -> bool {
    bool_setting("log.showRawLine")
}

/// `log.dataSourceBadgeDetail` (T-SqlLogDbTypeBadge): whether a row's target
/// database badge shows the whole connection fact (`方言 · 库名@host:port`) or
/// only the database type. Off by default, like the reference
/// (`PluginSettings.kt:478`); a display gate only — the row, the exports and the
/// history always keep the full string.
pub fn badge_detail() -> bool {
    bool_setting("log.dataSourceBadgeDetail")
}

// ---------------------------------------------------------------------------
// SQL Log: the list header's time column and method segment (T-对齐原版 W3-12)
// ---------------------------------------------------------------------------
//
// These four were "stored, never read": the four rows sat on the SQL Log page
// under 未实现（本版） while the list always printed the time in one fixed shape
// and always printed `Class#method`, so the page's switches changed nothing.

/// `log.timestampEnabled`: whether the list header shows a time segment at all.
///
/// Read by `views::log_panel` on every push (`state.showTimestamp`), so a flip
/// lands with the next frame and needs no restart.
pub fn timestamp_enabled() -> bool {
    bool_setting("log.timestampEnabled")
}

/// `log.showMethodName`: whether the header prints `Class#method` after the
/// source location (the reference's `showMethodInLogList`, off by default).
pub fn show_method_name() -> bool {
    bool_setting("log.showMethodName")
}

/// `log.timestampSource`: which clock a row's time is taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampSource {
    /// The time the log line itself states (the reference default).
    Log,
    /// The moment the plugin captured the event.
    Capture,
}

/// `log.timestampSource` as one of the two clocks. Anything but the token
/// `capture` reads as `log`: an unknown stored value keeps the default instead
/// of inventing a third source.
pub fn timestamp_source() -> TimestampSource {
    match string_setting("log.timestampSource").as_str() {
        "capture" => TimestampSource::Capture,
        _ => TimestampSource::Log,
    }
}

/// The timestamp shapes `log.timestampFormat` may name.
///
/// The stored string is **not** handed to a formatter. There is no date
/// formatter on wasm to hand it to, and a free format string would be a parser
/// of its own — one that could panic on a bad directive or quietly print
/// something other than what the user typed. So the row is matched against a
/// whitelist of the shapes the reference's own panel uses, and anything else
/// falls back to the declared default. The page is told the same thing: the
/// settings description lists these tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampFormat {
    /// `yyyy-MM-dd HH:mm:ss` — the declared default.
    DateTime,
    /// `yyyy-MM-dd HH:mm:ss.SSS` — with milliseconds.
    DateTimeMillis,
    /// `HH:mm:ss` — time of day only.
    TimeOfDay,
    /// `HH:mm:ss.SSS` — time of day with milliseconds.
    TimeOfDayMillis,
    /// `yyyy-MM-dd` — the date only.
    Date,
}

impl TimestampFormat {
    /// The token the settings page and [`timestamp_format`] share.
    pub fn token(self) -> &'static str {
        match self {
            TimestampFormat::DateTime => "yyyy-MM-dd HH:mm:ss",
            TimestampFormat::DateTimeMillis => "yyyy-MM-dd HH:mm:ss.SSS",
            TimestampFormat::TimeOfDay => "HH:mm:ss",
            TimestampFormat::TimeOfDayMillis => "HH:mm:ss.SSS",
            TimestampFormat::Date => "yyyy-MM-dd",
        }
    }

    /// Every whitelisted shape, in the order the settings description lists them.
    pub const ALL: [TimestampFormat; 5] = [
        TimestampFormat::DateTime,
        TimestampFormat::DateTimeMillis,
        TimestampFormat::TimeOfDay,
        TimestampFormat::TimeOfDayMillis,
        TimestampFormat::Date,
    ];

    /// The shape `token` names, or `None` for anything off the whitelist.
    pub fn parse(token: &str) -> Option<Self> {
        let token = token.trim();
        Self::ALL.into_iter().find(|shape| shape.token() == token)
    }
}

/// `log.timestampFormat` as one of the [`TimestampFormat`] shapes.
///
/// A stored value that names no whitelisted shape reads as the default, never
/// as an error on the page: the row says which shapes are honoured.
pub fn timestamp_format() -> TimestampFormat {
    TimestampFormat::parse(&string_setting("log.timestampFormat"))
        .unwrap_or(TimestampFormat::DateTime)
}

/// `table.prefix` as the render's table prefix (`None` when unset or blank).
pub fn table_prefix() -> Option<String> {
    Some(string_setting("table.prefix"))
        .map(|prefix| prefix.trim().to_string())
        .filter(|prefix| !prefix.is_empty())
}

/// `render.sqlCase` as the formatter's keyword case.
pub fn keyword_case() -> crate::core::dialect::KeywordCase {
    match string_setting("render.sqlCase").as_str() {
        "lower" => crate::core::dialect::KeywordCase::Lower,
        _ => crate::core::dialect::KeywordCase::Upper,
    }
}

/// `render.indentWidth` as a space count, clamped to 1..=8.
pub fn indent_width() -> usize {
    integer_setting("render.indentWidth").clamp(1, 8) as usize
}

// ---------------------------------------------------------------------------
// SQL Log: capture on start, the auto-saver (lane W47)
// ---------------------------------------------------------------------------
//
// These five were "stored, never read": the keys sat in [`DEFINITIONS`], on the
// SQL Log page and in the known-key list, but no code consumed them, so turning
// one on changed nothing. Lane W47 gives each a single reader here so the
// consumer never repeats a key string or a default.

/// `log.autoCaptureOnStart`: start capture when the plugin activates.
///
/// Read by [`crate::commands::capture_start::auto_start_on_activate`], which
/// runs the same chain the `capture-start` click runs.
pub fn auto_capture_on_start() -> bool {
    bool_setting("log.autoCaptureOnStart")
}

/// `log.autoSaveEnabled`: whether a snapshot is written to the SQL history.
///
/// Read by `views::log_panel::history`, which every auto-save goes through.
pub fn auto_save_enabled() -> bool {
    bool_setting("log.autoSaveEnabled")
}

/// `log.autoSaveFileNamePattern`: the snapshot's name, `$yyyy-MM-dd$` tokens and
/// all. A blank value means "use the built-in `sql-log-<stamp>.log`".
pub fn auto_save_file_name_pattern() -> String {
    string_setting("log.autoSaveFileNamePattern")
}

/// `log.autoSaveMaxFiles`: how many snapshots are kept.
///
/// Returned as stored (negative folded to 0); the caller owns the ceiling,
/// because that ceiling is a storage budget, not a setting.
pub fn auto_save_max_files() -> u64 {
    integer_setting("log.autoSaveMaxFiles").max(0) as u64
}

/// Formats `sql` the way the settings page asks: `render.sqlCase` for the
/// keyword case, `render.indentWidth` for the indent step.
///
/// Every view formats through this, so the two settings have one consumer each
/// instead of eight call sites repeating `core::format::format`. The configured
/// dialect still decides everything language-specific; the setting overrides the
/// keyword case, because `render.sqlCase` is the row the settings page owns and
/// `upper` is the value it declares for every dialect.
pub fn format_sql(sql: &str) -> String {
    let mut dialect = *crate::core::dialect::by_name(&string_setting("dialect.default"))
        .unwrap_or_else(|| {
            crate::core::dialect::by_name("MySQL").expect("MySQL is a declared dialect")
        });
    dialect.capabilities.keyword_case = keyword_case();
    crate::core::format::format_with_indent(sql, &dialect, indent_width())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use serde_json::Value;

    /// The eight settings pages as `(file stem, schema text)`, in manifest
    /// order.
    ///
    /// This is the only place the tests name a page: which page a key lives on
    /// is answered by looking the key up in these eight documents, so nobody
    /// has to maintain a 138-row key → file table by hand. The text is kept as
    /// well as the parsed value because the *order* of the rows is a fact of
    /// the document: the host reads the file with `ordered_properties`
    /// (`crates/ide-host/src/plugins/ui_points.rs`), while this crate's
    /// `serde_json` sorts object keys, so a parsed map cannot answer "which row
    /// comes first".
    fn page_texts() -> [(&'static str, &'static str); 8] {
        [
            ("ui-actions", include_str!("../settings/ui-actions.json")),
            ("shortcuts", include_str!("../settings/shortcuts.json")),
            ("sql-preview", include_str!("../settings/sql-preview.json")),
            (
                "table-mapping",
                include_str!("../settings/table-mapping.json"),
            ),
            ("sql-log", include_str!("../settings/sql-log.json")),
            ("mcp", include_str!("../settings/mcp.json")),
            ("about", include_str!("../settings/about.json")),
            ("engine", include_str!("../settings/engine.json")),
        ]
    }

    /// [`page_texts`] parsed into `(file stem, schema)`.
    fn pages() -> Vec<(&'static str, Value)> {
        page_texts()
            .into_iter()
            .map(|(name, text)| {
                let page: Value = serde_json::from_str(text)
                    .unwrap_or_else(|err| panic!("settings/{name}.json is not valid JSON: {err}"));
                (name, page)
            })
            .collect()
    }

    /// The property keys of `text`, in the order the file declares them.
    fn declared_order(text: &str) -> Vec<String> {
        text.lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("    \"")?;
                let (key, after) = rest.split_once("\": {")?;
                after.trim().is_empty().then(|| key.to_string())
            })
            .collect()
    }

    /// Every declared property, with the page it was declared on.
    fn declared_properties() -> std::collections::BTreeMap<String, (&'static str, Value)> {
        let mut declared = std::collections::BTreeMap::new();
        for (page, schema) in pages() {
            let properties = schema["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("settings/{page}.json declares properties"))
                .clone();
            for (key, property) in properties {
                assert!(
                    declared.insert(key.clone(), (page, property)).is_none(),
                    "{key} is declared on two settings pages"
                );
            }
        }
        declared
    }

    fn schema() -> Value {
        // The settings node is split into pages, one schema file each; the tests
        // assert every code-defined key is declared exactly once across them.
        let merged = declared_properties()
            .into_iter()
            .map(|(key, (_, property))| (key, property))
            .collect::<serde_json::Map<String, Value>>();
        Value::Object(serde_json::Map::from_iter([(
            "properties".to_string(),
            Value::Object(merged),
        )]))
    }

    #[test]
    fn every_title_is_chinese_and_non_empty() {
        for def in definitions() {
            assert!(!def.title.trim().is_empty(), "empty title on {}", def.key);
            assert!(
                def.title
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "title of {} is not Chinese: {}",
                def.key,
                def.title
            );
        }
        for group in GROUPS {
            assert!(!group.trim().is_empty(), "an empty group name");
        }
    }

    #[test]
    fn every_enum_default_is_one_of_its_options() {
        for def in definitions() {
            if let (Kind::Enum(options), DefaultValue::Str(value)) = (def.kind, def.default) {
                assert!(
                    options.contains(&value),
                    "default {value} missing from the enum of {}",
                    def.key
                );
            }
        }
    }

    #[test]
    fn locales_cover_every_title_and_group_with_the_same_key_set() {
        // The host reads `locales/en.json` and `locales/zh-CN.json` as one
        // catalog per language; a key present in one and missing from the other
        // shows the raw key in that language. The settings page renders titles
        // verbatim, so the Chinese title is the catalog key.
        let en: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../locales/en.json")).expect("en catalog");
        let zh: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../locales/zh-CN.json")).expect("zh catalog");
        assert_eq!(
            en.keys().collect::<Vec<_>>(),
            zh.keys().collect::<Vec<_>>(),
            "the two catalogs must share one key set"
        );
        for def in definitions() {
            for (name, catalog) in [("en", &en), ("zh-CN", &zh)] {
                let text = catalog.get(def.title).unwrap_or_else(|| {
                    panic!("{name} misses the title of {}: {}", def.key, def.title)
                });
                assert!(
                    !text.trim().is_empty(),
                    "{name} value is empty for {}",
                    def.key
                );
            }
        }
        for group in GROUPS {
            for (name, catalog) in [("en", &en), ("zh-CN", &zh)] {
                assert!(catalog.contains_key(*group), "{name} misses group {group}");
            }
        }
    }

    #[test]
    fn locales_cover_every_description_with_the_same_key_set() {
        // Same contract as the titles: the page prints the schema's
        // `description` verbatim, so the Chinese description *is* the catalog
        // key and every language must carry a row for it. Lane L5 added the 108
        // missing English rows; this test is what keeps the next one from being
        // forgotten.
        let en: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../locales/en.json")).expect("en catalog");
        let zh: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../locales/zh-CN.json")).expect("zh catalog");
        assert_eq!(
            en.keys().collect::<Vec<_>>(),
            zh.keys().collect::<Vec<_>>(),
            "the two catalogs must share one key set"
        );
        let schema = schema();
        let properties = schema["properties"].as_object().expect("properties");
        let mut described = 0usize;
        for (key, property) in properties {
            let Some(description) = property.get("description").and_then(Value::as_str) else {
                // A row without a `description` has nothing to translate.
                continue;
            };
            described += 1;
            for (name, catalog) in [("en", &en), ("zh-CN", &zh)] {
                let text = catalog.get(description).unwrap_or_else(|| {
                    panic!("{name} misses the description of {key}: {description}")
                });
                assert!(
                    !text.trim().is_empty(),
                    "{name} description is empty for {key}"
                );
            }
            // The English row is a translation: leaving the Chinese source text
            // in place (the failure mode this lane fixed for 108 rows) is not a
            // translation.
            assert_ne!(
                en.get(description).map(String::as_str),
                Some(description),
                "en still shows the Chinese description of {key}"
            );
        }
        assert!(described >= 100, "{} described rows", described);
    }

    #[test]
    fn the_build_number_default_carries_the_pinned_engine_digest() {
        // The About row's identity is "plugin version + pinned engine jar
        // digest". The digest is a committed fact (engine/ENGINE_VERSION.sha256);
        // this test fails when the schema default and the pin drift apart.
        let def = definition("about.buildNumber").expect("about.buildNumber");
        let DefaultValue::Str(value) = def.default else {
            panic!("about.buildNumber must default to a string")
        };
        let digest = include_str!("../engine/ENGINE_VERSION.sha256")
            .split_whitespace()
            .next()
            .expect("the engine pin file records a digest");
        assert!(value.contains(digest), "{value} misses the engine digest");
        let version = env!("CARGO_PKG_VERSION");
        assert!(value.contains(version), "{value} misses the plugin version");
    }

    #[test]
    fn accessors_read_the_user_value() {
        let host = MockHost::install();
        host.set_setting("nav.enabled", "true");
        host.set_setting("dialect.default", "\"PostgreSQL\"");
        host.set_setting("log.slowThresholdMs", "2500");
        assert!(get_bool("nav.enabled", false));
        assert_eq!(get_string("dialect.default", "MySQL"), "PostgreSQL");
        assert_eq!(get_i64("log.slowThresholdMs", 1000), 2500);
    }

    #[test]
    fn accessors_fall_back_to_the_default() {
        let _host = MockHost::install();
        assert!(get_bool("nav.enabled", true), "unset keys keep the default");
        assert_eq!(get_string("dialect.default", "MySQL"), "MySQL");
        assert_eq!(get_i64("log.slowThresholdMs", 1000), 1000);
    }

    #[test]
    fn wrong_typed_values_fall_back_instead_of_panicking() {
        let host = MockHost::install();
        host.set_setting("nav.enabled", "\"yes\"");
        host.set_setting("log.slowThresholdMs", "true");
        assert!(get_bool("nav.enabled", true));
        assert_eq!(get_i64("log.slowThresholdMs", 1000), 1000);
    }

    #[test]
    fn definitions_cover_every_field_with_unique_keys() {
        assert_eq!(definitions().len(), DEFINITIONS.len());
        let mut keys = std::collections::BTreeSet::new();
        for def in definitions() {
            assert!(keys.insert(def.key), "duplicate key {}", def.key);
        }
        assert_eq!(
            keys.len(),
            DEFINITIONS.len(),
            "the first release, the L34 parity keys, the L48 preview shell and the C14 interceptor keys share one table"
        );
    }

    #[test]
    fn definitions_use_every_group() {
        let mut groups = std::collections::BTreeSet::new();
        for def in definitions() {
            assert!(
                GROUPS.contains(&def.group),
                "unknown group {} on {}",
                def.group,
                def.key
            );
            groups.insert(def.group);
        }
        assert_eq!(groups.len(), GROUPS.len());
    }

    #[test]
    fn defaults_match_their_declared_kind() {
        for def in definitions() {
            match (def.kind, def.default) {
                (Kind::Bool, DefaultValue::Bool(_)) => {}
                (Kind::Integer, DefaultValue::Int(_)) => {}
                (Kind::String, DefaultValue::Str(_)) => {}
                (Kind::Enum(options), DefaultValue::Str(value)) => {
                    assert!(
                        options.contains(&value),
                        "default {value} missing from the enum of {}",
                        def.key
                    );
                }
                other => panic!("default/kind mismatch on {}: {other:?}", def.key),
            }
        }
    }

    #[test]
    fn navigation_providers_default_on_and_need_a_restart() {
        // Navigation, XML SQL injection and inlay hints ship enabled: the port's
        // whole point is seeing SQL where it is written. Diagnostics stay opt-in
        // (a project without a column source must not get noise).
        for key in ["nav.enabled", "injections.enabled", "inlay.enabled"] {
            let def = definition(key).expect(key);
            assert_eq!(
                def.default,
                DefaultValue::Bool(true),
                "{key} is on by default"
            );
            assert!(
                def.needs_restart,
                "{key} is read once when providers are built"
            );
        }
        let diag = definition("diagnostics.enabled").expect("diagnostics.enabled");
        assert_eq!(diag.default, DefaultValue::Bool(false));
        assert!(diag.needs_restart);
        assert!(
            !definition("dialect.mode")
                .expect("dialect.mode")
                .needs_restart
        );
    }

    #[test]
    fn the_l34_parity_keys_keep_the_reference_defaults() {
        // Lane L34: the keys the reference exposes and this build can actually
        // consume. Their defaults come from the reference panel, and every one is
        // read on the next push, so no restart is needed.
        //
        // `log.dataSourceBadgeDetail` joined on 2026-12-16 (T-SqlLogDbTypeBadge):
        // the capture decoder now reads the agent's `url`, so the badge it gates
        // carries a real value. The reference default is off
        // (`PluginSettings.kt:478`), which is what keeps a narrow panel's header
        // readable.
        let expected = [
            ("logs.displayMode", DefaultValue::Str("keyword_wrap")),
            ("log.showDuration", DefaultValue::Bool(true)),
            ("render.formatOnPreview", DefaultValue::Bool(true)),
            ("log.dataSourceBadgeDetail", DefaultValue::Bool(false)),
        ];
        for (key, default) in expected {
            let def = definition(key).unwrap_or_else(|| panic!("{key} is missing"));
            assert_eq!(def.default, default, "default of {key}");
            assert!(!def.needs_restart, "{key} is read on the next push");
        }
        // And it is wired: the accessor the panel reads follows the stored value.
        let host = MockHost::install();
        assert!(!badge_detail(), "the reference default is off");
        host.set_setting("log.dataSourceBadgeDetail", "true");
        assert!(badge_detail(), "the switch reaches the panel's reader");
        assert_eq!(
            definition("logs.displayMode")
                .expect("logs.displayMode")
                .kind,
            Kind::Enum(&["single", "keyword_wrap", "formatted"])
        );
    }

    #[test]
    fn the_c14_interceptor_keys_start_off_and_keep_the_reference_defaults() {
        // C14: a simulation the project may not use must never rewrite SQL
        // before the user asks for it, so every switch starts off. The column
        // and value defaults follow the reference (`deleted` / `0`,
        // `tenant_id` / `1`, `Page(1, 10)`).
        let switches = [
            "preview.injectLogicDelete",
            "preview.injectTenantLine",
            "preview.paginationSim",
        ];
        for key in switches {
            let def = definition(key).unwrap_or_else(|| panic!("{key} is missing"));
            assert_eq!(def.default, DefaultValue::Bool(false), "default of {key}");
            assert_eq!(def.group, "MyBatis Plus");
            assert!(!def.needs_restart, "{key} is read on the next render");
        }
        let strings = [
            ("preview.logicDeleteColumn", "deleted"),
            ("preview.logicDeleteValue", "0"),
            ("preview.tenantColumnName", "tenant_id"),
            ("preview.tenantColumnDefault", "1"),
        ];
        for (key, default) in strings {
            let def = definition(key).unwrap_or_else(|| panic!("{key} is missing"));
            assert_eq!(def.default, DefaultValue::Str(default), "default of {key}");
        }
        assert_eq!(
            definition("preview.paginationCurrent").map(|def| def.default),
            Some(DefaultValue::Int(1))
        );
        assert_eq!(
            definition("preview.paginationSize").map(|def| def.default),
            Some(DefaultValue::Int(10))
        );
    }

    #[test]
    fn the_entity_logic_delete_switch_starts_off_because_xml_previews_cannot_see_the_entity() {
        // The reference starts this one on (`PluginSettings.kt:191-196`) because
        // its wrapper path reads `@TableLogic` off the entity. This repository
        // ships the XML path, which cannot see the entity at all, so the switch
        // starts **off**: the XML path's row above is off for the same reason,
        // and an on switch nothing reads is exactly the "fake setting" the lane
        // is cleaning up. Lane L3 turns it on together with the wrapper path's
        // first consumer.
        let def = definition("preview.injectEntityLogicDelete").expect("the entity switch exists");
        assert_eq!(
            def.default,
            DefaultValue::Bool(false),
            "off until the wrapper path reads it"
        );
        assert_eq!(def.group, "MyBatis Plus");
        assert!(!def.needs_restart, "read on the next render");
    }

    #[test]
    fn the_setting_helpers_read_the_declared_default() {
        let _host = MockHost::install();
        assert!(!bool_setting("preview.injectLogicDelete"));
        assert!(!bool_setting("preview.injectEntityLogicDelete"));
        assert_eq!(string_setting("preview.logicDeleteColumn"), "deleted");
        assert_eq!(integer_setting("preview.paginationSize"), 10);
        assert_eq!(string_setting("no.such.key"), "");
        assert_eq!(integer_setting("no.such.key"), 0);
    }

    /// Integer keys whose readers clamp or reject out-of-range values, with the
    /// boundary each reader enforces, and the reader it comes from.
    ///
    /// Trade-off: the numbers are a hand copy, because a `clamp(10, 100_000)`
    /// argument is not a value Rust can export as a constant and inventing one
    /// per call site just to satisfy a test would put test scaffolding in
    /// production code. The copy is what the reconciliation below checks
    /// against the schema, so a drift between the page and the clamp fails here
    /// instead of at a user's keyboard. A new integer key with a clamp must be
    /// added here or to `BOUNDS_ONLY_IN_SCHEMA` — the test refuses to guess.
    const CODE_BOUNDS: &[(&str, Option<i64>, Option<i64>)] = &[
        // `views/log_panel/state.rs`: `.max(0)`.
        ("log.slowThresholdMs", Some(0), None),
        // `log_parse_options`: `(window > 0).then_some(window)`, so a stored 0
        // (or a negative) means "no time window".
        ("log.dedupeWindowMs", Some(0), None),
        // `log_parse_options`: `.max(2)`, a group of one is not N+1.
        ("log.nPlusOneThreshold", Some(2), None),
        // `log_parse_options` and `providers/hover.rs`: `.max(256)`.
        ("log.maxSqlLength", Some(256), None),
        // `capture/bridge.rs::refresh_policy`: `.max(1)`.
        ("log.refreshIntervalMs", Some(1), None),
        // `capture/bridge.rs::resolve_port` rejects anything outside 1..=65535.
        ("capture.port", Some(1), Some(65_535)),
        // `truncate_chars`: `.clamp(10, 100_000)`.
        ("render.truncateSql", Some(10), Some(100_000)),
        // `indent_width`: `.clamp(1, 8)`.
        ("render.indentWidth", Some(1), Some(8)),
        // `page_size`: `.clamp(1, 20_000)`.
        ("logs.pageSize", Some(1), Some(20_000)),
        // `engine_timeouts`: `.clamp(500, 600_000)` twice and `.clamp(0, 20)`.
        ("engine.startupTimeoutMs", Some(500), Some(600_000)),
        ("engine.requestTimeoutMs", Some(500), Some(600_000)),
        ("engine.maxRestarts", Some(0), Some(20)),
    ];

    /// Integer keys whose only reader stores the number as-is, so the schema's
    /// `minimum`/`maximum` is the whole contract and there is no clamp to
    /// compare with (the JSON is the authority here).
    const BOUNDS_ONLY_IN_SCHEMA: &[&str] = &[
        "log.timestampOffsetMinutes",
        "log.autoSaveMaxFiles",
        "log.stackMaxFrames",
        "preview.autoFoldThreshold",
        "preview.paginationCurrent",
        "preview.paginationSize",
        "preview.executionTimeoutSeconds",
    ];

    /// The clamp a reader applies to `key`, if it applies one.
    fn code_bounds(key: &str) -> Option<(Option<i64>, Option<i64>)> {
        CODE_BOUNDS
            .iter()
            .find(|row| row.0 == key)
            .map(|row| (row.1, row.2))
    }

    #[test]
    fn schema_json_matches_the_code_definitions() {
        // Layer 1 of lane W14: one table-driven reconciliation over all 138
        // keys. `declared_properties()` reverse-looks the eight `include_str!`
        // pages, so "which file does this key belong to" is answered by the
        // files themselves — a key that moved pages or lost its row fails with
        // the page name in the message, and there is no 138-row table to keep
        // in sync by hand.
        for (key, _, _) in CODE_BOUNDS {
            let def = definition(key)
                .unwrap_or_else(|| panic!("{key} is in CODE_BOUNDS but not in DEFINITIONS"));
            assert!(
                matches!(def.kind, Kind::Integer),
                "{key} carries a numeric clamp but is not an integer setting"
            );
        }
        let declared = declared_properties();
        assert_eq!(
            declared.len(),
            definitions().len(),
            "the eight pages declare {} properties, DEFINITIONS has {}",
            declared.len(),
            definitions().len()
        );

        for def in definitions() {
            let Some((page, property)) = declared.get(def.key) else {
                panic!("{} is on none of the eight settings pages", def.key)
            };
            assert_eq!(
                property.get("type").and_then(Value::as_str),
                Some(def.kind.json_type()),
                "type of {} (settings/{page}.json)",
                def.key
            );
            assert_eq!(
                property.get("title").and_then(Value::as_str),
                Some(def.title),
                "title of {} (settings/{page}.json)",
                def.key
            );
            assert_eq!(
                property.get("group").and_then(Value::as_str),
                Some(def.group),
                "group of {} (settings/{page}.json)",
                def.key
            );
            match (def.kind, def.default) {
                (_, DefaultValue::Bool(value)) => {
                    assert_eq!(property.get("default"), Some(&Value::Bool(value)))
                }
                (_, DefaultValue::Int(value)) => {
                    assert_eq!(property.get("default"), Some(&Value::from(value)))
                }
                (Kind::Enum(options), DefaultValue::Str(value)) => {
                    assert_eq!(property.get("default"), Some(&Value::from(value)));
                    let listed: Vec<&str> = property
                        .get("enum")
                        .and_then(Value::as_array)
                        .expect("enum properties list their options")
                        .iter()
                        .filter_map(Value::as_str)
                        .collect();
                    assert_eq!(listed, options, "enum options of {}", def.key);
                }
                (_, DefaultValue::Str(value)) => {
                    assert_eq!(property.get("default"), Some(&Value::from(value)))
                }
            }
            if matches!(def.kind, Kind::Integer) {
                let schema_bounds = (
                    property.get("minimum").and_then(Value::as_i64),
                    property.get("maximum").and_then(Value::as_i64),
                );
                match code_bounds(def.key) {
                    // A clamped key's page must declare exactly the clamp: a
                    // user typing 10 into a 500-floor field gets clamped
                    // silently, so the form has to show the boundary.
                    Some(bounds) => assert_eq!(
                        schema_bounds, bounds,
                        "the page and the reader disagree on the range of {} \
                         (settings/{page}.json)",
                        def.key
                    ),
                    None => assert!(
                        BOUNDS_ONLY_IN_SCHEMA.contains(&def.key),
                        "{} is an integer key with no row in CODE_BOUNDS: say \
                         whether a reader clamps it, then add it to CODE_BOUNDS \
                         or to BOUNDS_ONLY_IN_SCHEMA",
                        def.key
                    ),
                }
            }
        }
    }

    #[test]
    fn schema_has_no_extra_properties() {
        let schema = schema();
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties");
        for key in properties.keys() {
            assert!(definition(key).is_some(), "{key} is not in DEFINITIONS");
        }
    }

    /// The group the C-tier keys of the 2026-12-03 audit live in.
    const UNAVAILABLE_GROUP: &str = "未实现（本版）";
    /// The title suffix every one of those rows carries.
    const UNAVAILABLE_SUFFIX: &str = "（本版不可用）";
    /// How many keys the audit measured as "no consumer in this build"
    /// (§4.3 of `docs/开发计划/20261203-1710-T-设置项假接线清账-开发计划.md`):
    /// 138 keys = 73 wired + 5 wired by that lane + 60 that lane listed, plus
    /// one more it found afterwards = 61. The five `shortcuts.*` rows left this
    /// set on 2026-12-04: they are still not read by the plugin, but they are
    /// now titled as a read-only reference that points at IDE Keymap instead of
    /// pretending to be an unavailable feature. `log.dataSourceBadgeDetail` left
    /// on 2026-12-16 (T-SqlLogDbTypeBadge): the capture decoder now reads the
    /// agent's `url`, so the row badge has a real target-database value for the
    /// switch to gate. The four header keys left on T-对齐原版 W3-12
    /// (`log.timestampEnabled` / `timestampFormat` / `timestampSource` /
    /// `showMethodName`): the list now reads each of them on every push.
    // 50 when lane L-E handed over; lane L-D then gave four of them a real
    // consumer (log.stackMaxFrames, log.sourceFrameSkipPrefixes,
    // log.sourceFrameBizJarPrefixes, engine.javaPath), so they left the group.
    const UNAVAILABLE_COUNT: usize = 46;

    #[test]
    fn the_unavailable_keys_say_so_in_their_title_group_and_position() {
        // The host's `SettingSchema` has no `disabled`/`readOnly` flag
        // (`crates/ide-host/src/plugins/ui_points.rs`), so a key this build
        // cannot honour looks exactly like a working one unless the page says
        // otherwise. Three facts have to hold together, and each one alone is
        // easy to lose in a later edit:
        //
        // 1. the row says it in its title and its description;
        // 2. it sits in `未实现（本版）`, the last group of the page;
        // 3. every such row is at the end of its page's `properties`, so the
        //    unusable rows never interleave with the working ones.
        assert_eq!(
            GROUPS.last().copied(),
            Some(UNAVAILABLE_GROUP),
            "the unavailable group is the last heading on the page"
        );
        let mut unavailable = 0usize;
        for (page, text) in page_texts() {
            let schema: Value = serde_json::from_str(text).expect("parsed above");
            let properties = schema["properties"].as_object().expect("properties");
            let mut seen_unavailable = false;
            // `declared_order`, not the parsed map: this crate's `serde_json`
            // sorts keys, the host keeps the file's order.
            for key in declared_order(text) {
                let property = properties
                    .get(&key)
                    .unwrap_or_else(|| panic!("{key} is in settings/{page}.json but not parsed"));
                let group = property.get("group").and_then(Value::as_str);
                let title = property
                    .get("title")
                    .and_then(Value::as_str)
                    .expect("title");
                let description = property
                    .get("description")
                    .and_then(Value::as_str)
                    .expect("description");
                if group == Some(UNAVAILABLE_GROUP) {
                    unavailable += 1;
                    seen_unavailable = true;
                    assert!(
                        title.ends_with(UNAVAILABLE_SUFFIX),
                        "title of {key} (settings/{page}.json) misses {UNAVAILABLE_SUFFIX}: {title}"
                    );
                    assert!(
                        description.starts_with("本版不可用："),
                        "description of {key} (settings/{page}.json) does not open with 本版不可用："
                    );
                    assert!(
                        description.ends_with("。此项可保存但不生效。"),
                        "description of {key} (settings/{page}.json) does not end with the effect line"
                    );
                    let def = definition(&key).unwrap_or_else(|| panic!("{key} is not declared"));
                    assert_eq!(
                        def.group, UNAVAILABLE_GROUP,
                        "group of {key} in DEFINITIONS"
                    );
                    assert_eq!(def.title, title, "title of {key} in DEFINITIONS");
                } else {
                    assert!(
                        !seen_unavailable,
                        "{key} (settings/{page}.json) follows an unavailable row: the group has to sit at the end of the page"
                    );
                    assert!(
                        !title.ends_with(UNAVAILABLE_SUFFIX),
                        "{key} says it is unavailable but sits in {group:?}"
                    );
                }
            }
        }
        assert_eq!(
            unavailable, UNAVAILABLE_COUNT,
            "the audit measured {UNAVAILABLE_COUNT} keys with no consumer"
        );
    }

    // -----------------------------------------------------------------------
    // Lane contracts (plan §11.2)
    // -----------------------------------------------------------------------

    /// B-48 (T-对齐原版 W4-6): `mcp.disabledTools` is a hand-typed comma list,
    /// so a typo used to be silent — the name matched nothing and the tool
    /// stayed enabled. The guard reads the twelve names from the contract the
    /// MCP lane publishes, not from a constant here, so a rename there breaks
    /// this test instead of the user's settings page.
    #[test]
    fn every_disabled_tool_name_is_one_of_the_twelve_declared_tools() {
        let host = MockHost::install();
        let declared = mcp_declared_tools();
        assert_eq!(declared.len(), 12, "{declared:?}");
        assert!(
            declared.iter().all(|name| name.starts_with("sqlv_")),
            "{declared:?}"
        );
        assert!(mcp_unknown_disabled_tools().is_empty(), "nothing typed yet");

        // The twelve declared names all pass, and none of them is reported.
        host.set_setting("mcp.disabledTools", &format!("\"{}\"", declared.join(",")));
        assert_eq!(mcp_disabled_tools(), declared, "all twelve are kept");
        assert!(
            mcp_unknown_disabled_tools().is_empty(),
            "every declared name is known: {:?}",
            mcp_unknown_disabled_tools()
        );

        // A typo is reported rather than silently ignored, and the good names
        // around it still work.
        host.set_setting(
            "mcp.disabledTools",
            "\"sqlv_explain, sqlv_explian, sqlv_render_logs\"",
        );
        assert_eq!(
            mcp_unknown_disabled_tools(),
            vec!["sqlv_explian".to_string()],
            "the mistyped name is the one reported"
        );
        assert_eq!(
            mcp_disabled_tools().len(),
            3,
            "the list itself is kept whole"
        );

        // And the description on the settings page lists exactly the declared
        // names, so the page cannot tell the user a name the contract dropped.
        let schema = schema();
        let description = schema["properties"]["mcp.disabledTools"]["description"]
            .as_str()
            .expect("the row is described");
        for name in &declared {
            assert!(
                description.contains(name.as_str()),
                "the description misses {name}: {description}"
            );
        }
    }

    #[test]
    fn the_mcp_gate_reads_its_three_keys() {
        let host = MockHost::install();
        assert!(mcp_enabled(), "MCP tools ship enabled");
        assert!(mcp_disabled_tools().is_empty());
        host.set_setting("mcp.enabled", "false");
        host.set_setting(
            "mcp.disabledTools",
            "\" sqlv_explain , ,sqlv_render_logs \"",
        );
        assert!(!mcp_enabled());
        assert_eq!(
            mcp_disabled_tools(),
            vec!["sqlv_explain".to_string(), "sqlv_render_logs".to_string()],
            "whitespace is trimmed and empty entries are dropped"
        );
    }

    #[test]
    fn masking_is_one_switch_across_three_keys() {
        let host = MockHost::install();
        assert!(!mask_enabled(), "masking ships off");
        for key in ["mcp.mask", "log.desensitize", "log.displayMask"] {
            host.set_setting(key, "true");
            assert!(mask_enabled(), "{key} alone turns masking on");
            host.set_setting(key, "false");
            assert!(!mask_enabled());
        }
    }

    #[test]
    fn mask_text_masks_the_sensitive_shapes_and_nothing_else() {
        // Pure function: no host, no settings.
        assert_eq!(mask_text("13812345678"), "***", "a mobile number");
        assert_eq!(mask_text("138-1234-5678"), "***", "a grouped mobile number");
        assert_eq!(mask_text("11010519900307123X"), "***", "an 18-digit ID");
        assert_eq!(mask_text("110105199003071"), "***", "a 15-digit ID");
        assert_eq!(mask_text("6222020200112233445"), "***", "a bank card");
        assert_eq!(
            mask_text("zhang.san+tag@corp.example.com"),
            "***",
            "an e-mail"
        );
        assert_eq!(
            mask_text("select * from t where phone = '13812345678'"),
            "select * from t where phone = '***'"
        );
        assert_eq!(mask_text(""), "", "the empty string");
        assert_eq!(
            mask_text("张三的手机号是13812345678"),
            "张三的手机号是***",
            "Chinese text keeps its characters"
        );
        assert_eq!(
            mask_text("select id, name from user where id = 42 limit 100"),
            "select id, name from user where id = 42 limit 100",
            "ordinary SQL is untouched"
        );
        assert_eq!(
            mask_text("order_id"),
            "order_id",
            "identifiers are untouched"
        );
        assert_eq!(mask_text("2026-12-01 22:07:00"), "2026-12-01 22:07:00");
    }

    #[test]
    fn truncate_chars_reads_the_setting_and_clamps_it() {
        let host = MockHost::install();
        assert_eq!(truncate_chars(), 180, "the reference default");
        host.set_setting("render.truncateSql", "500");
        assert_eq!(truncate_chars(), 500);
        host.set_setting("render.truncateSql", "0");
        assert_eq!(truncate_chars(), 10, "clamped up");
        host.set_setting("render.truncateSql", "1000000");
        assert_eq!(truncate_chars(), 100_000, "clamped down");
    }

    #[test]
    fn crud_colors_fall_back_to_the_theme_variables() {
        let host = MockHost::install();
        let defaults = crud_colors();
        assert_eq!(defaults.select, "var(--openidea-link)");
        assert_eq!(defaults.insert, "var(--openidea-success)");
        assert_eq!(defaults.update, "var(--openidea-warning)");
        assert_eq!(defaults.delete, "var(--openidea-danger)");
        assert_eq!(defaults.for_type("create"), "", "no row for CREATE");

        host.set_setting("logs.crud.select", "\"#FF0000\"");
        assert_eq!(crud_colors().select, "#FF0000");
        host.set_setting("logs.crud.select", "\"red; background: url(x)\"");
        assert_eq!(
            crud_colors().select,
            "var(--openidea-link)",
            "anything that is not a hex colour falls back"
        );
        host.set_setting("logs.crud.insert", "\"#abc\"");
        assert_eq!(
            crud_colors().insert,
            "#abc",
            "the three-digit form is a colour"
        );
    }

    #[test]
    fn engine_timeouts_read_the_engine_page() {
        let host = MockHost::install();
        let defaults = engine_timeouts();
        assert_eq!(defaults.startup_ms, 5000);
        assert_eq!(defaults.request_ms, 30000);
        assert_eq!(defaults.max_restarts, 3);
        host.set_setting("engine.startupTimeoutMs", "30000");
        host.set_setting("engine.requestTimeoutMs", "10");
        host.set_setting("engine.maxRestarts", "99");
        let changed = engine_timeouts();
        assert_eq!(changed.startup_ms, 30_000);
        assert_eq!(changed.request_ms, 500, "clamped up to the floor");
        assert_eq!(changed.max_restarts, 20, "clamped to the ceiling");
    }

    #[test]
    fn page_size_is_one_range_for_every_reader() {
        let host = MockHost::install();
        assert_eq!(page_size(), 200, "the schema's default");
        host.set_setting("logs.pageSize", "20000");
        assert_eq!(page_size(), 20_000);
        host.set_setting("logs.pageSize", "999999");
        assert_eq!(page_size(), 20_000, "clamped to the schema's maximum");
        host.set_setting("logs.pageSize", "0");
        assert_eq!(page_size(), 1, "clamped to the schema's minimum");
        let def = definition("logs.pageSize").expect("logs.pageSize");
        assert_eq!(def.default, DefaultValue::Int(200));
        let page: Value =
            serde_json::from_str(include_str!("../settings/sql-log.json")).expect("sql-log page");
        let property = &page["properties"]["logs.pageSize"];
        assert_eq!(property["minimum"], Value::from(1));
        assert_eq!(property["maximum"], Value::from(20_000));
    }

    // -- setting scope (D3 of the 2026-12-05 acceptance) -------------------

    /// The shape the desktop app really writes: one `plugins` line holding an
    /// inline table per plugin id (copied from the demo project's own file).
    const INLINE_TABLE: &str = "\
plugins = { \"other.plugin\" = { \"log.prefix\" = \"Nope:\" }, \"songrenshuo.mybatis-sql-visualizer\" = { \"capture.port\" = 17891, \"log.prefix\" = \"Preparing2:\", \"logs.pageSize\" = 5 } }
";

    /// The other shape a settings file can carry: a table header per plugin.
    const TABLE_HEADER: &str = "\
[editor]
fontSize = 14

[plugins.\"songrenshuo.mybatis-sql-visualizer\"]
\"log.prefix\" = \"Preparing2:\"
\"logs.pageSize\" = 5

[plugins.\"other.plugin\"]
\"log.prefix\" = \"Nope:\"
";

    #[test]
    fn the_project_layer_is_named_when_it_carries_the_key() {
        // Guard (defect 2): the settings window shows the global value while the
        // plugin runs on the project override. Naming the layer is the fix.
        let host = MockHost::install();
        host.set_setting("log.prefix", "\"Preparing2:\"");
        host.set_setting("logs.pageSize", "5");
        host.add_file(".openidea/settings.toml", INLINE_TABLE);
        assert_eq!(scope_of("log.prefix"), Scope::Project);
        assert_eq!(scope_of("logs.pageSize"), Scope::Project);
    }

    #[test]
    fn a_table_header_shape_is_read_too() {
        let host = MockHost::install();
        host.set_setting("log.prefix", "\"Preparing2:\"");
        host.add_file(".openidea/settings.toml", TABLE_HEADER);
        assert_eq!(scope_of("log.prefix"), Scope::Project);
    }

    #[test]
    fn a_project_value_the_host_rejected_is_not_labelled_project() {
        // The host filters a stored value through `SettingSchema::accepts` and
        // silently falls back. When that happened, the file is not the source of
        // the value in force, so the label must not claim it is.
        let host = MockHost::install();
        host.set_setting("log.prefix", "\"Preparing:\"");
        host.add_file(".openidea/settings.toml", INLINE_TABLE);
        assert_eq!(
            scope_of("log.prefix"),
            Scope::Default,
            "the project value was not the one in force"
        );
    }

    #[test]
    fn without_a_project_layer_the_label_falls_back_to_global_then_default() {
        let host = MockHost::install();
        // Nothing stored anywhere: the schema default is in force.
        assert_eq!(scope_of("log.prefix"), Scope::Default);
        // A stored non-default value with no project entry is the global layer.
        host.set_setting("log.prefix", "\"SQL:\"");
        assert_eq!(scope_of("log.prefix"), Scope::Global);
        // A key the schema does not declare cannot be attributed.
        assert_eq!(scope_of("no.such.key"), Scope::Default);
    }

    #[test]
    fn a_missing_or_unreadable_project_file_is_not_a_failure() {
        // No project at all (activation, a window without one): the probe stays
        // quiet instead of guessing.
        let host = MockHost::install();
        host.set_project_root(None);
        host.set_setting("log.prefix", "\"SQL:\"");
        assert_eq!(scope_of("log.prefix"), Scope::Global);
        // A project whose settings file was never written is the same case.
        host.set_project_root(Some("/project"));
        assert_eq!(scope_of("log.prefix"), Scope::Global);
    }

    #[test]
    fn the_toml_probe_reads_only_the_named_plugins_keys() {
        // Pure scanner: the same key under another plugin id must not leak in.
        let plugin = PLUGIN_ID;
        assert_eq!(
            project_toml_json(INLINE_TABLE, plugin, "log.prefix").as_deref(),
            Some("\"Preparing2:\"")
        );
        assert_eq!(
            project_toml_json(INLINE_TABLE, plugin, "logs.pageSize").as_deref(),
            Some("5")
        );
        assert_eq!(
            project_toml_json(TABLE_HEADER, plugin, "log.prefix").as_deref(),
            Some("\"Preparing2:\"")
        );
        // Absent key, absent plugin, and a value shape the plugin never declares.
        assert_eq!(
            project_toml_json(INLINE_TABLE, plugin, "log.paramPrefix"),
            None
        );
        assert_eq!(
            project_toml_json(INLINE_TABLE, "absent.plugin", "log.prefix"),
            None
        );
        assert_eq!(
            project_toml_json(
                "[plugins.\"songrenshuo.mybatis-sql-visualizer\"]\n\"log.prefix\" = [\"a\"]\n",
                plugin,
                "log.prefix"
            ),
            None
        );
        // Escapes come back as the JSON the host would have produced.
        assert_eq!(
            project_toml_json(
                "plugins = { \"songrenshuo.mybatis-sql-visualizer\" = { \"log.prefix\" = \"a\\\"b\" } }\n",
                plugin,
                "log.prefix"
            )
            .as_deref(),
            Some("\"a\\\"b\"")
        );
    }

    #[test]
    fn the_scope_probe_names_the_plugin_the_manifest_declares() {
        // The project file keys plugin values by manifest id; a rename that
        // missed this constant would make every label read "global".
        let manifest = include_str!("../plugin.toml");
        assert!(
            manifest.contains(&format!("id = \"{PLUGIN_ID}\"")),
            "plugin.toml id must match PLUGIN_ID"
        );
        assert_eq!(PROJECT_SETTINGS_FILE, ".openidea/settings.toml");
    }

    #[test]
    fn the_enhanced_capture_rows_default_matches_the_schema() {
        // Lane W17: the row is a real switch now, so its default is the
        // reference's (`PluginSettings.enhancedCaptureEnabled = true`). Read from
        // both sides: the Rust table and the shipped schema.
        let def = definition("log.enhancedCapture").expect("log.enhancedCapture");
        assert_eq!(def.kind, Kind::Bool);
        assert_eq!(def.default, DefaultValue::Bool(true));
        let page: Value =
            serde_json::from_str(include_str!("../settings/sql-log.json")).expect("sql-log page");
        let property = &page["properties"]["log.enhancedCapture"];
        assert_eq!(property["default"], Value::from(true));
        let description = property["description"]
            .as_str()
            .expect("the row describes itself");
        assert!(
            !description.contains("此项暂不单独生效"),
            "the self-exemption is gone: {description}"
        );
        assert!(
            description.contains("net:127.0.0.1"),
            "the description names the grant that gates it: {description}"
        );
    }

    #[test]
    fn the_render_display_helpers_read_their_keys() {
        let host = MockHost::install();
        assert_eq!(params_separator(), ", ", "the reference default");
        assert!(show_confidence());
        assert!(show_raw_line());
        assert_eq!(table_prefix(), None, "an empty prefix means off");
        assert_eq!(indent_width(), 4, "the formatter's own step");
        assert_eq!(keyword_case(), crate::core::dialect::KeywordCase::Upper);

        host.set_setting("render.paramsSeparator", "\" | \"");
        host.set_setting("render.showConfidence", "false");
        host.set_setting("log.showRawLine", "false");
        host.set_setting("table.prefix", "\" sys_ \"");
        host.set_setting("render.indentWidth", "99");
        host.set_setting("render.sqlCase", "\"lower\"");
        host.set_setting("render.paramsSeparator", "\"\"");
        assert_eq!(params_separator(), ", ", "an empty separator falls back");
        assert!(!show_confidence());
        assert!(!show_raw_line());
        assert_eq!(table_prefix(), Some("sys_".to_string()), "trimmed");
        assert_eq!(indent_width(), 8, "clamped to the ceiling");
        assert_eq!(keyword_case(), crate::core::dialect::KeywordCase::Lower);
    }

    #[test]
    fn the_render_and_colour_rows_declare_the_values_their_readers_assume() {
        // Three rows changed defaults when their readers landed, and each one is
        // a value a user can observe on the first render, so they are pinned
        // here rather than only through behaviour tests:
        // - `render.sqlCase` has no `preserve`: the formatter normalises keywords
        //   and cannot keep the source casing, so the row offers upper/lower and
        //   starts at `upper`, which is what every dialect table declares.
        // - `render.indentWidth` starts at 4, the width `core::format`'s layout is
        //   written against (its `DEFAULT_INDENT_WIDTH`).
        // - `logs.crud.*` start empty, meaning "follow the IDE theme"; a hex value
        //   is what fixes a colour.
        let sql_case = definition("render.sqlCase").expect("render.sqlCase");
        assert_eq!(sql_case.kind, Kind::Enum(&["upper", "lower"]));
        assert_eq!(sql_case.default, DefaultValue::Str("upper"));

        let indent = definition("render.indentWidth").expect("render.indentWidth");
        assert_eq!(indent.default, DefaultValue::Int(4));
        assert_eq!(
            indent.default,
            DefaultValue::Int(crate::core::format::DEFAULT_INDENT_WIDTH as i64),
            "the setting's default is the formatter's own step"
        );

        for key in [
            "logs.crud.select",
            "logs.crud.insert",
            "logs.crud.update",
            "logs.crud.delete",
        ] {
            let def = definition(key).unwrap_or_else(|| panic!("{key} is missing"));
            assert_eq!(
                def.default,
                DefaultValue::Str(""),
                "{key} follows the theme until a hex colour is set"
            );
        }
    }

    #[test]
    fn format_sql_follows_the_two_render_settings() {
        let host = MockHost::install();
        let upper = format_sql("select id from t where a = 1 and b = 2");
        assert!(upper.contains("SELECT"), "{upper}");
        host.set_setting("render.sqlCase", "\"lower\"");
        let lower = format_sql("SELECT id FROM t WHERE a = 1");
        assert!(
            !lower.chars().any(|c| c.is_ascii_uppercase()),
            "keywords are lower-cased: {lower}"
        );
        host.set_setting("render.sqlCase", "\"upper\"");
        host.set_setting("render.indentWidth", "2");
        let narrow = format_sql("select id from t where a = 1 and b = 2");
        let wide = {
            host.set_setting("render.indentWidth", "4");
            format_sql("select id from t where a = 1 and b = 2")
        };
        assert_ne!(narrow, wide, "the indent step changes the layout");
        assert!(
            wide.lines().any(|line| line.starts_with("    ")),
            "a four-space step: {wide}"
        );
    }

    // -----------------------------------------------------------------------
    // Lane W14, layer 2: every key's read-back
    // -----------------------------------------------------------------------
    //
    // The tests above name their keys by hand, which is why 80 of the 138 had
    // never been touched by a test at all: a key was covered only if someone
    // happened to write a behaviour test around it. The two tests below are the
    // other shape — they start from `definitions()` and finish at the accessor,
    // so a new key is covered the moment it is declared.

    /// One round-tripped value: what went into the store, and what the accessor
    /// must hand back.
    #[derive(Debug, PartialEq)]
    enum Probe {
        Bool(bool),
        Int(i64),
        Str(String),
    }

    impl Probe {
        /// The value as the JSON text the host stores (`true`, `2500`, `"sql"`).
        fn stored(&self) -> String {
            match self {
                Probe::Bool(value) => value.to_string(),
                Probe::Int(value) => value.to_string(),
                Probe::Str(value) => {
                    serde_json::to_string(value).expect("a string carries over to JSON")
                }
            }
        }
    }

    /// `default` as the value an unset key must read back.
    fn probe_of_default(default: DefaultValue) -> Probe {
        match default {
            DefaultValue::Bool(value) => Probe::Bool(value),
            DefaultValue::Int(value) => Probe::Int(value),
            DefaultValue::Str(value) => Probe::Str(value.to_string()),
        }
    }

    /// A legal stored value that differs from `def`'s declared default.
    ///
    /// Integers stay inside the schema's range on purpose: this layer proves the
    /// store → typed read chain, and feeding a clamped key an out-of-range value
    /// would mix "did the value arrive" with "did the clamp fire" into one
    /// assertion. The clamps have their own tests (layer 1 pins their bounds).
    fn probe_for(def: &SettingDef, property: &Value) -> Probe {
        match (def.kind, def.default) {
            (Kind::Bool, DefaultValue::Bool(default)) => Probe::Bool(!default),
            (Kind::Integer, DefaultValue::Int(default)) => {
                let minimum = property.get("minimum").and_then(Value::as_i64);
                let maximum = property.get("maximum").and_then(Value::as_i64);
                let inside = |value: &i64| {
                    minimum.is_none_or(|min| *value >= min)
                        && maximum.is_none_or(|max| *value <= max)
                };
                let value = [default + 1, default - 1]
                    .into_iter()
                    .find(inside)
                    .unwrap_or_else(|| {
                        panic!(
                            "{}: the schema range holds no value other than the default {default}",
                            def.key
                        )
                    });
                Probe::Int(value)
            }
            (Kind::Enum(options), DefaultValue::Str(default)) => Probe::Str(
                options
                    .iter()
                    .find(|option| **option != default)
                    .unwrap_or_else(|| {
                        panic!("{}: the enum offers no value other than {default}", def.key)
                    })
                    .to_string(),
            ),
            (Kind::String, DefaultValue::Str(default)) => {
                let value = format!("{} probe", def.key);
                assert_ne!(
                    value, default,
                    "{}: the probe must differ from the default",
                    def.key
                );
                Probe::Str(value)
            }
            other => panic!("default/kind mismatch on {:?}", other),
        }
    }

    /// The typed helper production code reads `def`'s kind through.
    fn read_back(def: &SettingDef) -> Probe {
        match def.kind {
            Kind::Bool => Probe::Bool(bool_setting(def.key)),
            Kind::Integer => Probe::Int(integer_setting(def.key)),
            Kind::String | Kind::Enum(_) => Probe::Str(string_setting(def.key)),
        }
    }

    /// Keys this layer cannot prove, one reason per line.
    ///
    /// Empty, and that is the finding rather than an omission: every one of the
    /// 138 rows has a parameterless reader for its kind — `bool_setting`,
    /// `integer_setting` and `string_setting` resolve the declared default from
    /// `DEFINITIONS` and take only the key, and the named accessors below take
    /// no arguments either. Nothing here needs the "set it and assert it does
    /// not panic" fallback. A new key whose only reader needs an argument (so
    /// it is not a pure getter) belongs here, one line with its reason — not as
    /// a batch.
    const EXEMPT: &[(&str, &str)] = &[];

    /// The 80 keys no test had ever named before lane W14.
    ///
    /// Measured as "the key string appears in no `#[cfg(test)]` module of `src/`
    /// or `tests/`". Listed so the number in the lane report stays checkable and
    /// a rename shows up as a failure instead of a silently narrower layer 2.
    /// They are a subset of the `definitions()` walk below, so the walk — not
    /// this list — is what actually covers them.
    const PREVIOUSLY_UNNAMED: &[&str] = &[
        // ui-actions (22)
        "nav.showLineMarkers",
        "nav.localMarkers",
        "ui.gutter.mapperXml",
        "ui.gutter.annotation",
        "ui.gutter.jpaHql",
        "ui.gutter.jdbc",
        "ui.gutter.inlineFallback",
        "ui.gutter.wrapperChain",
        "ui.mapperNavYield",
        "ui.xmlInlineSql",
        "ui.ibatisXml",
        "injections.language",
        "ui.consolePrepMode",
        "ui.pagesXmlSourceMode",
        "ui.joinDiagramNative",
        "inlay.insertColumns",
        "diagnostics.unknownColumn",
        "diagnostics.dialectQuotes",
        "ui.onboardingAnchorTip",
        "ui.dialectTip",
        "ui.firstCaptureGuide",
        "ui.language",
        // shortcuts (5)
        "shortcuts.preview",
        "shortcuts.sqlToJava",
        "shortcuts.explain",
        "shortcuts.count",
        "shortcuts.sample",
        // sql-preview (20)
        "dialect.quoteIdentifiers",
        "preview.replaceParams",
        "preview.emptyParamFill",
        "preview.verticalPairAnnotation",
        "preview.autoFoldEnabled",
        "preview.autoFoldThreshold",
        "preview.literalParamRecovery",
        "preview.injectTenantOnInsert",
        "preview.dataPermissionHint",
        "preview.dataPermissionCondition",
        "preview.paginationCount",
        "preview.jdbcPreview",
        "preview.explainStructured",
        "preview.explainRetention",
        "preview.executionTimeoutSeconds",
        "codegen.reverseWrapperFormat",
        "codegen.manualEntitySelection",
        "codegen.libraryEntitySweep",
        "render.dateFormat",
        "render.exportFormat",
        // table-mapping (4)
        "table.ignoredFields",
        "table.inferenceStrategy",
        "table.columnCalibration",
        "preview.embeddedColumnNaming",
        // sql-log (25)
        "log.autoCaptureOnStart",
        "log.autoOpenOnCapture",
        "log.autoOpenYield",
        "log.stopOnWindowClose",
        // `log.timestampEnabled` / `log.timestampFormat` / `log.timestampSource`
        // / `log.showMethodName` left on T-对齐原版 W3-12: the list reads them
        // (`views::log_panel::tests::the_timestamp_*`, `…_the_method_segment_*`).
        "log.dataSourceBadgeDetail",
        "log.nPlusOneThreshold",
        "log.ignoreParamsInDedupe",
        "log.refreshIntervalMs",
        "log.timestampOffsetMinutes",
        "log.hibernateSqlPrefix",
        "log.hibernateParamPrefix",
        "log.shardingSphereEnabled",
        "log.autoSaveEnabled",
        "log.autoSavePath",
        "log.autoSaveFileNamePattern",
        "log.autoSaveMaxFiles",
        "log.autoInjectInterceptor",
        "log.enhancedCapture",
        "log.stackMaxFrames",
        "log.sourceFrameSkipPrefixes",
        "log.sourceFrameBizJarPrefixes",
        // engine (4)
        "engine.downloadUrl",
        "engine.autoDownload",
        "engine.degradePolicy",
        "engine.javaPath",
    ];

    #[test]
    fn every_key_reads_back_what_the_user_stored() {
        // One pass over all 138 rows: unset reads the declared default, set
        // reads the stored value. What this proves is the key → store → typed
        // accessor chain for every key — the half that used to be untested for
        // the 80 keys below. It does not prove what the *consumer* does with
        // the value: for keys whose only reader in this build is the store
        // (`shortcuts.*`, `engine.javaPath`, the `ui.*` switches the panel
        // reads on the JS side), the chain is all there is to prove, and the
        // settings page's `description` is what tells the user so.
        let host = MockHost::install();
        let declared = declared_properties();
        let mut covered = 0usize;
        for def in definitions() {
            let (_, property) = declared
                .get(def.key)
                .unwrap_or_else(|| panic!("{} is on none of the eight settings pages", def.key));
            assert_eq!(
                read_back(def),
                probe_of_default(def.default),
                "{} does not read its declared default when unset",
                def.key
            );
            let stored = probe_for(def, property);
            host.set_setting(def.key, &stored.stored());
            assert_eq!(
                read_back(def),
                stored,
                "{} does not read back the value the user stored",
                def.key
            );
            covered += 1;
        }
        assert_eq!(
            covered,
            definitions().len(),
            "every key in DEFINITIONS is read back"
        );

        assert_eq!(
            PREVIOUSLY_UNNAMED.len(),
            76,
            "the lane measured 80 keys with no test of their own; four left on \
             T-对齐原版 W3-12"
        );
        for key in PREVIOUSLY_UNNAMED {
            assert!(
                definition(key).is_some(),
                "{key} is no longer a setting — drop it from PREVIOUSLY_UNNAMED"
            );
        }

        // Printed on purpose: the two numbers the lane report quotes, and the
        // exemption table (empty today) for whoever reviews the coverage.
        eprintln!(
            "W14 layer 2: {} keys read back, {} of them previously unnamed, EXEMPT {} entries {:?}",
            covered,
            PREVIOUSLY_UNNAMED.len(),
            EXEMPT.len(),
            EXEMPT
        );
    }

    #[test]
    fn the_log_parse_options_read_every_key_they_own() {
        // The one named accessor that owns keys from the previously-unnamed
        // set: `log_parse_options` is the single reader the panel, the capture
        // bridge and `render-log` share, and four of the 80
        // (`log.nPlusOneThreshold`, `log.ignoreParamsInDedupe`,
        // `log.hibernateSqlPrefix`, `log.hibernateParamPrefix`) reach behaviour
        // only through it. So these keys get the semantic assertion, not just
        // the store echo: every field of the struct it returns is pinned.
        let host = MockHost::install();
        let defaults = log_parse_options();
        assert_eq!(defaults.slow_threshold_ms, 1000.0);
        assert_eq!(defaults.n_plus_one_threshold, 5);
        assert!(!defaults.ignore_params_in_dedupe);
        assert_eq!(defaults.max_sql_len, 20_000);
        assert_eq!(defaults.timestamp_offset_minutes, 0);
        assert_eq!(defaults.sql_prefix, "Preparing:");
        assert_eq!(defaults.param_prefix, "Parameters:");
        assert!(defaults.mixed_prefix);
        assert!(defaults.filter_keywords.is_empty());
        assert_eq!(defaults.time_prefix, "Time:");
        assert!(defaults.hibernate_enabled);
        assert_eq!(defaults.hibernate_sql_prefix, "Hibernate:");
        assert_eq!(defaults.hibernate_param_prefix, "binding parameter");
        assert!(defaults.jdbc_enabled);
        assert!(defaults.shardingsphere_enabled);
        // `log.dedupeWindowMs` follows its declared default, like every other
        // key here: unset means the reference's 60 s window is **on**
        // (`PluginSettings.kt:910`), and a stored 0 still means "off". The
        // fallback used to be a hard 0, which turned dedupe's time window off
        // for every user who never opened the setting.
        assert_eq!(
            definition("log.dedupeWindowMs").map(|def| def.default),
            Some(DefaultValue::Int(60_000))
        );
        assert_eq!(defaults.dedupe_window_ms, Some(60_000));

        host.set_setting("log.slowThresholdMs", "2500");
        host.set_setting("log.nPlusOneThreshold", "7");
        host.set_setting("log.ignoreParamsInDedupe", "true");
        host.set_setting("log.dedupeWindowMs", "9000");
        host.set_setting("log.maxSqlLength", "4096");
        host.set_setting("log.timestampOffsetMinutes", "-480");
        host.set_setting("log.prefix", "\"==> Preparing:\"");
        host.set_setting("log.paramPrefix", "\"==> Parameters:\"");
        host.set_setting("log.mixedPrefix", "false");
        host.set_setting("log.filterKeywords", "\"select; ;exec \"");
        host.set_setting("log.timePrefix", "\"Elapsed:\"");
        host.set_setting("log.hibernateEnabled", "false");
        host.set_setting("log.hibernateSqlPrefix", "\"Hibernate SQL:\"");
        host.set_setting("log.hibernateParamPrefix", "\"binding:\"");
        host.set_setting("log.jdbcEnabled", "false");
        host.set_setting("log.shardingSphereEnabled", "false");

        let changed = log_parse_options();
        assert_eq!(changed.slow_threshold_ms, 2500.0);
        assert_eq!(changed.n_plus_one_threshold, 7);
        assert!(changed.ignore_params_in_dedupe);
        assert_eq!(changed.dedupe_window_ms, Some(9000));
        assert_eq!(changed.max_sql_len, 4096);
        assert_eq!(changed.timestamp_offset_minutes, -480);
        assert_eq!(changed.sql_prefix, "==> Preparing:");
        assert_eq!(changed.param_prefix, "==> Parameters:");
        assert!(!changed.mixed_prefix);
        assert_eq!(
            changed.filter_keywords,
            vec!["select".to_string(), "exec".to_string()],
            "semicolon separated, trimmed, empties dropped"
        );
        assert_eq!(changed.time_prefix, "Elapsed:");
        assert!(!changed.hibernate_enabled);
        assert_eq!(changed.hibernate_sql_prefix, "Hibernate SQL:");
        assert_eq!(changed.hibernate_param_prefix, "binding:");
        assert!(!changed.jdbc_enabled);
        assert!(!changed.shardingsphere_enabled);

        // The page says 0 means "no window", and the reader agrees: only a
        // positive window reaches the parser.
        host.set_setting("log.dedupeWindowMs", "0");
        assert_eq!(
            log_parse_options().dedupe_window_ms,
            None,
            "a stored 0 still turns the time window off"
        );
    }
}
