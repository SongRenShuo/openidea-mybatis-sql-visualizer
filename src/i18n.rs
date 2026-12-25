//! Bilingual text (T2-4).
//!
//! The pure-logic layer returns dotted lower-case message keys (for example
//! `log.entry.params_missing` or `params.unknown_type`); this module maps them
//! to text. The language comes from [`openidea_plugin::host::locale`]: a tag
//! starting with `zh` selects Chinese, anything else English.
//!
//! Unknown keys return the key itself, so a missing translation is visible in
//! the UI instead of disappearing. The test module enumerates every known key
//! and fails if one of them would fall through.

use openidea_plugin::host;

/// `(key, English, Chinese)` for every key this plugin produces.
pub const TABLE: &[(&str, &str, &str)] = &[
    // SQL log panel (T2-1).
    (
        "view.logs.empty",
        "No SQL statements captured yet.",
        "尚未捕获到 SQL 语句。",
    ),
    // The reference's empty state is a second guidance line under
    // `log.panel.empty` (lane A); the panel shows both in the muted status ink.
    // This build cannot read a run console (a platform limit), so the wording
    // names the two channels that really exist: the agent's enhanced capture
    // (permission-gated) and manual pasting (permission-free). The button it
    // tells the reader to click is the toolbar's `view.logs.button.capture_start`
    // ("Start capture" / 「开始捕捉」) — the earlier bare "Capture" named no
    // control at all, the same defect as the stale menu path above.
    (
        "view.logs.empty.hint",
        "Click Start capture and start your application: enhanced capture connects automatically while the permission is granted. Without it, paste console logs into the \"Log to SQL\" tab — that restores SQL without any permission. For real parameters and exact timings, enable Enhanced Capture in Settings.",
        "点「开始捕捉」并启动应用，已授权限时增强捕获会自动接入；未授予权限或不使用 agent 时，直接把控制台日志粘进「日志转 SQL」页签即可还原（无需任何权限）。想要参数实参与精确耗时，可在设置页开启增强捕获。",
    ),
    ("view.logs.paused", "Live refresh paused", "实时刷新已暂停"),
    ("view.logs.button.pause", "Pause", "暂停"),
    ("view.logs.button.resume", "Resume", "继续"),
    ("view.logs.button.clear", "Clear", "清空"),
    // Lane W17: the click's own answer, painted before the host replies.
    (
        "view.logs.button.capture_connecting",
        "Connecting…",
        "正在连接…",
    ),
    ("view.logs.button.copy", "Copy SQL", "复制 SQL"),
    ("view.logs.filter.all", "All", "全部"),
    (
        "view.logs.filter.keyword",
        "Filter statements…",
        "筛选语句…",
    ),
    // SQL log panel — L17 filter row / list / status / menu.
    ("view.logs.filter.types_title", "SQL type", "SQL 类型"),
    ("view.logs.filter.none", "None", "无"),
    ("view.logs.filter.count_suffix", "selected", "项"),
    ("view.logs.filter.select_all", "All", "全选"),
    ("view.logs.filter.select_none", "None", "全不选"),
    (
        "view.logs.filter.slow_only",
        "Slow statements only",
        "只看慢查询",
    ),
    ("view.logs.filter.search", "Search", "搜索"),
    ("view.logs.filter.dedupe", "Deduplicate", "去重"),
    ("view.logs.filter.match_case", "Aa", "Aa"),
    (
        "view.logs.filter.match_case_title",
        "Match case",
        "区分大小写",
    ),
    ("view.logs.filter.regex", ".*", ".*"),
    ("view.logs.filter.regex_title", "Regular expression", "正则"),
    ("view.logs.filter.hits_suffix", "matches", "条命中"),
    ("view.logs.filter.regex_error", "Invalid regex", "正则无效"),
    ("view.logs.slow_prefix", "Slow", "慢"),
    (
        "view.logs.status.console_prefix",
        "Console: scanned",
        "控制台：已扫描",
    ),
    ("view.logs.status.console_suffix", "lines", "行"),
    (
        "view.logs.status.agent_off",
        "Enhanced: off",
        "增强：未开启",
    ),
    (
        "view.logs.status.agent_events_prefix",
        "Enhanced: received",
        "增强：已收事件",
    ),
    // Why the enhanced channel is empty while its socket is up: the agent's own
    // heartbeat counters separate "stopped itself", "no hooks" and "never fired".
    (
        "view.logs.status.agent_gate",
        "agent stopped itself (no CONFIG)",
        "agent 已自停：未收到 CONFIG",
    ),
    (
        "view.logs.status.agent_no_hooks",
        "no hooks woven",
        "agent 未织入任何钩子",
    ),
    (
        "view.logs.status.agent_idle",
        "hooks woven, nothing fired",
        "钩子已装，未命中任何 SQL",
    ),
    // Lane A: a capture start that keeps being refused while the plugin dials
    // (the target application is not up yet). `{port}` is filled in by the page.
    (
        "view.logs.status.capture_waiting",
        "Waiting for the target application (port {port})",
        "等待目标应用启动（端口 {port}）",
    ),
    // Lane L-D §2.2 (D-21): the capture itself is paused — distinct from the
    // panel list freeze (`view.logs.paused`): the socket stays open, the
    // agent is told to stop and in-flight events are discarded.
    (
        "view.logs.status.capture_paused",
        "Capture paused — press Resume capture to continue",
        "捕获已暂停——按「恢复捕获」继续",
    ),
    // Lane L-D §2.2 (D-04): the reconnect budget ran out after {rounds}
    // rounds; press Start capture to try again.
    (
        "view.logs.status.capture_given_up",
        "Capture gave up after {rounds} rounds — press Start capture to try again",
        "捕获已放弃（{rounds} 轮后）——按「开始捕获」重试",
    ),
    // The restart button next to the given-up sentence (same op as the
    // capture button's start: `capture-start`).
    (
        "view.logs.status.capture_restart",
        "Start capture",
        "开始捕获",
    ),
    // Lane capture-retry-backoff: the tier the retry ladder is on, appended to
    // the waiting sentence above. `{secs}` is filled in by the page.
    (
        "view.logs.status.capture_retry_next",
        "retry in {secs} s",
        "{secs} 秒后重试",
    ),
    // Lane capture-port-range: the two states the window adds. The first is a
    // connected session on a neighbour of the port the manifest pins; the second
    // is the whole window walked with nothing answering. Both are complete
    // sentences so the bar never reads as a bare port number.
    (
        "view.logs.status.capture_shifted",
        "Port moved to {port} ({first} was taken)",
        "已顺延到端口 {port}（{first} 被占用）",
    ),
    // The other direction: `capture.port` sits **above** the port the manifest
    // pins, so the scan walks its own window first and only then falls back down
    // to the agent's port. Saying "{first} was taken" here would be a lie — the
    // window was empty, not busy (2026-12-07 field report: the bar read
    // "已顺延到端口 17890（17891 被占用）" while nothing was on 17891).
    (
        "view.logs.status.capture_fell_back",
        "Agent is on {port} (nothing answered on {first})",
        "agent 在端口 {port} 上（{first} 上没有服务）",
    ),
    (
        "view.logs.status.capture_exhausted",
        "Ports {first}–{last} are all taken",
        "端口 {first}–{last} 全被占用",
    ),
    // The other reading of a walked window: every port refused, so nothing is
    // listening yet. Saying "all taken" here would be a false statement about
    // the machine (seen on 2026-12-05: ten free ports reported as taken).
    (
        "view.logs.status.capture_window_idle",
        "Nothing listening on ports {first}–{last}",
        "端口 {first}–{last} 内没有服务在监听",
    ),
    // B2 (2026-12-11): the scan also tries the port the agent's manifest pins,
    // which is outside the setting's window whenever `capture.port` moved off it.
    // A bar that only names the window reads as "wrong range" while the agent
    // sits on 17890, so this sentence is appended to both range readings above.
    (
        "view.logs.status.capture_fallback",
        "the agent's own port {port} was tried too",
        "也试过 agent 自己钉的端口 {port}",
    ),
    // H7: a listener that completed the WebSocket upgrade but never said
    // `HELLO` is neither "all ports taken" nor "nothing listening". The status
    // bar names the one port that answered so the reader can look at the right
    // process; the longer Output sentence (`capture.not_our_agent`) explains the
    // missing handshake.
    (
        "view.logs.status.capture_not_our_agent",
        "Port {port} answers, but it is not our capture agent",
        "端口 {port} 上有服务在应答，但不是本插件的捕获 agent",
    ),
    ("view.logs.status.total_prefix", "Total", "共"),
    ("view.logs.status.total_suffix", "rows", "条"),
    (
        "view.logs.status.truncated_prefix",
        "Truncated to cap",
        "已截断到上限",
    ),
    // I-组 gap: the 8 MiB buffer cap. Stated when the oldest lines were dropped
    // even though the row count is under `logs.pageSize`.
    (
        "view.logs.status.buffer_truncated",
        "Buffer full, oldest lines dropped",
        "缓冲已满，已丢弃最早的行",
    ),
    // D3 of the 2026-12-05 acceptance: the truncation segment names the layer
    // `logs.pageSize` came from, because the settings window reopens on
    // `Global` and an override then reads as "my value did not persist".
    (
        "view.logs.status.cap_project",
        "overridden by the project",
        "项目覆盖",
    ),
    // D1 of the same acceptance: the empty state (and both log commands) say
    // why a MyBatis console parsed to nothing. Whole sentences on purpose —
    // the panel renders them as-is, and the command Output prints the same text.
    (
        "log.prefix.mismatch",
        "Found {0} line(s) that look like MyBatis log rows, but the current prefix is `{1}` and nothing matched.",
        "识别到 {0} 行疑似 MyBatis 日志，但当前前缀是 `{1}`，未匹配。",
    ),
    (
        "log.prefix.mismatch.hint",
        "Set \"SQL prefix\" to `{0}` under Settings › Tools › MyBatis SQL Visualizer › SQL Log, or set it back to the default `Preparing:`.",
        "在 设置 › 工具 › MyBatis SQL Visualizer › SQL 日志 里把「SQL 前缀」改成 `{0}`，或改回默认值 `Preparing:`。",
    ),
    (
        "log.prefix.mismatch.mixed",
        "\"Lenient prefix\" is off as well: a prefix inside the line (`==>  Preparing:`) is not recognised, so turn that on too.",
        "另外「启用混合前缀」是关闭的：`==>  Preparing:` 这种行内前缀不会被识别，需要一并开启。",
    ),
    (
        "log.prefix.mismatch.project",
        "That prefix comes from the project's own settings (.openidea/settings.toml), which override the global value.",
        "这个前缀来自项目自己的设置（.openidea/settings.toml），它覆盖了全局值。",
    ),
    ("view.logs.badge.dedupe_prefix", "⨉", "⨉"),
    ("view.logs.badge.group_prefix", "×", "×"),
    ("view.logs.menu.copy_sql", "Copy SQL", "复制 SQL"),
    // E-11 (T-对齐原版 W3-9): the 14th row action — copy the statement in one
    // of the three display shapes the list itself renders.
    (
        "view.logs.menu.copy_sql_mode",
        "Copy SQL (by display mode)",
        "复制 SQL（按显示模式）",
    ),
    ("view.logs.copy_mode.single", "Single line", "单行"),
    (
        "view.logs.copy_mode.keyword_wrap",
        "Keyword wrap",
        "关键字换行",
    ),
    ("view.logs.copy_mode.formatted", "Formatted", "格式化"),
    ("view.logs.menu.copy_time", "Copy timestamp", "复制时间戳"),
    (
        "view.logs.menu.export",
        "Export visible rows",
        "导出可见行集",
    ),
    // Row actions (lane L28): jump, focus, delete, mute.
    ("view.logs.menu.jump_java", "Jump to Java", "跳转到 Java"),
    (
        "view.logs.menu.jump_xml",
        "Jump to Mapper XML",
        "跳转到 Mapper XML",
    ),
    (
        "view.logs.menu.focus_method",
        "Focus by method",
        "按方法聚焦",
    ),
    (
        "view.logs.menu.focus_request",
        "Focus by request",
        "按请求聚焦",
    ),
    ("view.logs.menu.delete", "Delete this row", "删除此行"),
    (
        "view.logs.menu.block_method",
        "Mute this method",
        "屏蔽此方法",
    ),
    ("view.logs.menu.suppress", "Suppress this SQL", "屏蔽此 SQL"),
    (
        "view.logs.suppress.added",
        "Suppression rule added for this SQL; the row disappears from the list, copy and export.",
        "已把这条 SQL 加入屏蔽规则；该行不再出现在列表、复制与导出结果里。",
    ),
    ("view.logs.focus.method_prefix", "Method", "方法"),
    ("view.logs.focus.request_prefix", "Request", "请求"),
    ("view.logs.focus.clear", "Clear focus", "清除聚焦"),
    ("view.logs.blocked.prefix", "Muted", "已屏蔽"),
    (
        "view.logs.blocked.clear",
        "Show muted methods again",
        "恢复被屏蔽的方法",
    ),
    (
        "view.logs.jump.unavailable",
        "The file cannot be opened from here; the position is on the clipboard and in the Output channel.",
        "此处无法打开文件；位置已复制到剪贴板并输出到 Output 通道。",
    ),
    // SQL history jump (lane W49): the two `history-jump-*` ops used to swallow
    // every failure, so a click that could not open the target was invisible.
    // Each miss now states itself in the Output channel; the three messages
    // separate the three causes (no `class#method` on the line, the index has no
    // unique target, the host refused to open the resolved location).
    (
        "view.logs.history.jump.no_source",
        "Cannot jump: this log line names no class#method",
        "无法跳转：这条日志没有类名#方法信息",
    ),
    (
        "view.logs.history.jump.not_indexed",
        "Cannot jump: the project index has no {target} (not indexed, or not in this project)",
        "无法跳转：工程索引里找不到 {target}（可能未索引或不在当前工程）",
    ),
    (
        "view.logs.history.jump.open_failed",
        "Cannot jump: could not open {position} ({reason})",
        "无法跳转：打开 {position} 失败（{reason}）",
    ),
    // Toolbar actions and interactions (lane L26).
    (
        "view.logs.button.capture_start",
        "Start capture",
        "开始捕捉",
    ),
    ("view.logs.button.capture_stop", "Stop capture", "停止捕捉"),
    // Lane capture-button: the Stop click's own frame. The button paints this
    // before the host has answered, because the answer can be seconds late and
    // a click that paints nothing is the bug report itself.
    (
        "view.logs.button.capture_stopping",
        "Stopping…",
        "正在停止…",
    ),
    (
        "view.logs.button.scroll_end",
        "Scroll to bottom",
        "滚动到底",
    ),
    (
        "view.logs.button.sort_duration",
        "Sort by duration",
        "按耗时排序",
    ),
    (
        "view.logs.sort.time_title",
        "Sorted by time (ascending)",
        "按时间正序",
    ),
    (
        "view.logs.sort.duration_title",
        "Sorted by duration (descending)",
        "按耗时降序",
    ),
    // Sort popup (lane A): the reference's seven `log.sort.*` menu entries, in
    // its `sortOptions()` order, plus the `log.sort.label` tooltip prefix.
    ("view.logs.sort.label", "Sort:", "排序："),
    ("view.logs.sort.time_asc", "Time ↑", "时间升序"),
    ("view.logs.sort.time_desc", "Time ↓", "时间降序"),
    ("view.logs.sort.duration_asc", "Duration ↑", "耗时升序"),
    ("view.logs.sort.duration_desc", "Duration ↓", "耗时降序"),
    ("view.logs.sort.sequence", "Row #", "行号"),
    (
        "view.logs.sort.structure",
        "Structure clusters",
        "同结构聚类",
    ),
    (
        "view.logs.sort.database",
        "Group by database",
        "按目标库分组",
    ),
    ("view.logs.button.blocked", "Blocked methods", "屏蔽的方法"),
    ("view.logs.blocked.title", "Blocked methods", "已屏蔽的方法"),
    (
        "view.logs.blocked.empty",
        "No methods are blocked.",
        "暂无屏蔽的方法。",
    ),
    ("view.logs.button.settings", "Settings", "设置"),
    ("view.logs.settings.title", "Settings", "设置"),
    (
        "view.logs.settings.guide",
        "Open Settings › Tools › MyBatis SQL Visualizer › SQL Log to change the dialect and log options.",
        "请在 设置 › 工具 › MyBatis SQL Visualizer › SQL 日志 中修改方言与日志选项。",
    ),
    // P16: the host builds the settings window once per process and that build
    // is slow on the platform's side, so the gear answers before it opens.
    (
        "view.logs.settings.opening",
        "Opening settings…",
        "正在打开设置…",
    ),
    ("view.logs.button.help", "Help", "帮助"),
    ("view.logs.status.follow_on", "Following latest", "跟随最新"),
    ("view.logs.status.follow_off", "Follow paused", "跟随已暂停"),
    (
        "view.logs.group.expand",
        "Expand this group of statements",
        "展开这组同结构语句",
    ),
    (
        "view.logs.group.collapse",
        "Collapse this group",
        "折叠这组语句",
    ),
    (
        "view.logs.help.title",
        "Keyboard shortcuts and interactions",
        "快捷键与交互速查",
    ),
    (
        "view.logs.help.search",
        "Ctrl+F: open the search row (case / regex toggles)",
        "Ctrl+F：打开搜索行（可切换大小写/正则）",
    ),
    (
        "view.logs.help.tab",
        "Ctrl+Tab / Ctrl+Shift+Tab: switch tabs",
        "Ctrl+Tab / Ctrl+Shift+Tab：切换页签",
    ),
    (
        "view.logs.help.dblclick",
        "Double-click a row: send its SQL to the SQL Preview workbench",
        "双击行：把该行 SQL 送入「SQL 预览」工作台",
    ),
    (
        "view.logs.help.menu",
        "Right-click a row: copy SQL / copy timestamp / delete / mute / suppress this SQL / send to SQL→Java / send to Log→SQL / jump to source / jump to Mapper XML / focus by method / focus by request / focus by template / export visible rows",
        "右键行：复制 SQL / 复制时间戳 / 删除 / 屏蔽此方法 / 屏蔽此 SQL / 发送到 SQL→Java / 发送到 日志→SQL / 跳转源码 / 跳转 Mapper XML / 按方法聚焦 / 按请求聚焦 / 按模板聚焦 / 导出可见行集",
    ),
    (
        "view.logs.help.scroll",
        "Scroll the list: leaving the bottom pauses follow; scroll back or click Scroll to bottom to resume",
        "滚动列表：滚离底部即暂停跟随，滚回底部或点「滚动到底」恢复",
    ),
    (
        "view.logs.help.sort",
        "Sort by duration: toggles between time order and duration order",
        "「按耗时排序」：在时间正序与耗时降序间切换",
    ),
    (
        "view.logs.help.blocked",
        "Blocked methods: view the muted methods and restore them all",
        "「屏蔽的方法」：查看已屏蔽的方法并全部恢复",
    ),
    ("view.logs.type.select", "SELECT", "SELECT"),
    ("view.logs.type.insert", "INSERT", "INSERT"),
    ("view.logs.type.update", "UPDATE", "UPDATE"),
    ("view.logs.type.delete", "DELETE", "DELETE"),
    ("view.logs.type.create", "CREATE", "CREATE"),
    ("view.logs.type.drop", "DROP", "DROP"),
    // Preview workbench (T2-2).
    ("view.workbench.title", "SQL Workbench", "SQL 工作台"),
    ("view.workbench.sql", "SQL", "SQL"),
    ("view.workbench.params", "Parameters", "参数"),
    ("view.workbench.dialect", "Dialect", "方言"),
    ("view.workbench.copy", "Copy", "复制"),
    ("view.workbench.export", "Export", "导出"),
    (
        "view.workbench.empty",
        "The previewed SQL shows here.",
        "预览的 SQL 显示在此处。",
    ),
    (
        "view.workbench.copied",
        "Copied to the clipboard.",
        "已复制到剪贴板。",
    ),
    ("view.workbench.confidence", "Confidence", "置信度"),
    ("view.workbench.confidence.exact", "Exact", "精确"),
    ("view.workbench.confidence.partial", "Partial", "部分"),
    (
        "view.workbench.confidence.unresolved",
        "Unresolved",
        "未解析",
    ),
    ("view.workbench.confidence.unknown", "Unknown", "未知"),
    ("view.workbench.no_dialect", "Dialect unknown", "未知方言"),
    // Workbench layout and protocol (lane L18, docs/registration/L18.md).
    (
        "view.workbench.hint.input",
        "Paste or type SQL / a mapper XML fragment, then click \"Parse & Preview\". Supports ? / #{name} placeholders and <select>/<insert>/<update>/<delete> blocks.",
        "粘贴或输入 SQL / mapper XML 片段，然后点「解析预览」。支持 ? / #{名称} 占位符与 <select>/<insert>/<update>/<delete> 语句块。",
    ),
    (
        "view.workbench.action.resolve",
        "Parse & Preview",
        "解析预览",
    ),
    ("view.workbench.action.format", "Format", "格式化"),
    (
        "view.workbench.action.load_file",
        "Load from File…",
        "从文件加载…",
    ),
    (
        "view.workbench.load_file.title",
        "Select a SQL or mapper XML file",
        "选择 SQL 或 mapper XML 文件",
    ),
    ("view.workbench.action.clear", "Clear", "清空"),
    (
        "view.workbench.action.open_dialog",
        "Open in Dialog",
        "在弹框中打开",
    ),
    (
        "view.workbench.open_dialog.note",
        "Open the preview in a modal dialog (Escape closes it).",
        "在模态弹框中打开预览（Esc 关闭）。",
    ),
    (
        "view.workbench.dialog.note",
        "The preview in its own dialog; Escape or Close returns to the editor.",
        "独立弹框中的预览；Esc 或「关闭」回到编辑器。",
    ),
    ("view.workbench.action.close", "Close", "关闭"),
    ("view.workbench.action.copy_sql", "Copy SQL", "复制 SQL"),
    ("view.workbench.action.explain", "Explain", "执行计划"),
    ("view.workbench.action.refresh", "Refresh", "刷新"),
    ("view.workbench.action.more", "More", "更多"),
    (
        "view.workbench.more.note",
        "Export, diff, share, qualify columns and rollback",
        "导出、差异对比、分享、含表列名与回滚",
    ),
    ("view.workbench.banner.dismiss", "Dismiss", "关闭"),
    ("view.workbench.params.name", "Param {0}", "参数 {0}"),
    ("view.workbench.action.execute", "Execute SQL", "执行 SQL"),
    (
        "view.workbench.execute.note",
        "This plugin never executes user SQL; use Open in Query Console to fill the statement into a console (still not run)",
        "本插件从不执行用户 SQL；用「在 Query Console 打开」把当前 SQL 预填进控制台（仍不执行）",
    ),
    ("view.workbench.mode", "Display mode", "显示模式"),
    ("view.workbench.mode.normal", "Normal", "普通"),
    ("view.workbench.mode.formatted", "Formatted", "格式化"),
    ("view.workbench.tab.sql", "SQL", "SQL"),
    ("view.workbench.tab.raw", "Original", "原文"),
    ("view.workbench.tab.columns", "Columns", "列信息"),
    (
        "view.workbench.columns.empty",
        "No column information: this build does not connect to the database.",
        "无列信息：本版不连接数据库。",
    ),
    (
        "view.workbench.reason.title",
        "Why it could not be rendered",
        "未能还原的原因",
    ),
    // The other half of the same split: a render that happened keeps its SQL
    // and explains how final it is under this heading, so its notes never read
    // as the heading above (`wrapper.render.note`, `wrapper.condition_runtime`).
    ("view.workbench.note.title", "Notes", "说明"),
    ("view.workbench.kind.sql", "SQL", "SQL"),
    ("view.workbench.kind.xml", "mapper XML", "mapper XML 片段"),
    ("view.workbench.kind.wrapper", "Wrapper", "Wrapper 链"),
    (
        "view.workbench.dialect.default_suffix",
        " (default)",
        "（默认）",
    ),
    (
        "view.workbench.dialect.hint",
        "Change it in Settings → Tools → MyBatis SQL Visualizer",
        "在 Settings → 工具 → MyBatis SQL Visualizer 修改",
    ),
    (
        "view.workbench.cap.quote",
        "Identifier quotes: {0} … {1}",
        "标识符引号：{0} … {1}",
    ),
    (
        "view.workbench.cap.pagination",
        "Pagination: {0}",
        "分页形态：{0}",
    ),
    (
        "view.workbench.cap.keyword_case",
        "Keyword case: {0}",
        "关键字大小写：{0}",
    ),
    (
        "view.workbench.advice",
        "Performance advice: {0} findings ({1} error, {2} warning)",
        "性能建议 {0} 条（严重 {1}，警告 {2}）",
    ),
    (
        "view.workbench.advice.none",
        "No performance findings.",
        "无性能建议。",
    ),
    (
        "view.workbench.status.empty",
        "Input is empty. Paste SQL or a mapper XML fragment first.",
        "输入为空。请先粘贴 SQL 或 mapper XML 片段。",
    ),
    (
        "view.workbench.status.resolved",
        "Parsed as {0}, {1} parameter(s).",
        "已解析为{0}，参数 {1} 个。",
    ),
    (
        "view.workbench.status.partial",
        "Partially rendered — check the result against the source.",
        "部分内容未能还原，请与原文核对。",
    ),
    (
        "view.workbench.status.unresolved",
        "Could not render — the reason is in the SQL tab.",
        "未能还原，原因见「SQL」页签。",
    ),
    ("view.workbench.status.cleared", "Cleared.", "已清空。"),
    (
        "view.workbench.status.copy_empty",
        "Parse a statement first, then copy.",
        "请先解析预览 SQL 或片段，再复制。",
    ),
    (
        "view.workbench.status.exported",
        "Exported to the Output panel.",
        "已导出到 Output 面板。",
    ),
    (
        "view.workbench.status.export_empty",
        "Parse a statement first, then export.",
        "请先解析预览 SQL 或片段，再导出。",
    ),
    (
        "view.workbench.status.formatted",
        "Formatted.",
        "已格式化。",
    ),
    (
        "view.workbench.status.format_unchanged",
        "Formatting left the text unchanged.",
        "格式化未改变文本。",
    ),
    (
        "view.workbench.status.format_xml_skipped",
        "A mapper XML fragment is not SQL-formatted.",
        "mapper XML 片段不做 SQL 格式化。",
    ),
    (
        "view.workbench.status.format_wrapper_skipped",
        "Java wrapper code is not SQL-formatted.",
        "Java Wrapper 代码不做 SQL 格式化。",
    ),
    (
        "view.workbench.status.format_unknown_dialect",
        "Unknown dialect: not formatted.",
        "方言未知，未格式化。",
    ),
    (
        "view.workbench.status.loaded",
        "Loaded from {0}.",
        "已从 {0} 加载。",
    ),
    (
        "view.workbench.status.load_no_project",
        "No open project to load a file from. {0}",
        "没有打开的项目，无法从工程加载文件。{0}",
    ),
    (
        "view.workbench.status.load_no_files",
        "No .xml or .sql file found in the project.",
        "工程内没有找到 .xml / .sql 文件。",
    ),
    (
        "view.workbench.status.load_failed",
        "Could not read {0}: {1}",
        "读取 {0} 失败：{1}",
    ),
    (
        "view.workbench.status.dialect_readonly",
        "The dialect comes from the settings page and cannot be changed here.",
        "方言来自设置页，不能在此修改。",
    ),
    // Workbench parameters, clipboard import and rollback (lane L27).
    ("view.workbench.action.rebind", "Rebind", "重绑定"),
    (
        "view.workbench.action.import_clipboard",
        "Import from Clipboard",
        "从剪贴板导入",
    ),
    ("view.workbench.action.rollback", "Rollback SQL", "回滚 SQL"),
    (
        "view.workbench.rollback.note",
        "Builds the rollback plan from the primary key (read-only, nothing runs); needs an entity wrapper chain",
        "按主键生成回滚计划（只读，不执行）；需要实体 wrapper 链",
    ),
    // Lane L44: the "更多" menu's two usable entries plus the one the renderer
    // would have to provide.
    ("view.workbench.action.diff", "Diff with source", "差异对比"),
    (
        "view.workbench.diff.title",
        "SQL preview diff",
        "SQL 预览差异",
    ),
    ("view.workbench.diff.inline", "inline statement", "行内语句"),
    (
        "view.workbench.diff.note",
        "Original on the left, rendered SQL on the right; open it in the platform diff viewer.",
        "左侧原文、右侧渲染出的 SQL，在平台差异查看器中打开。",
    ),
    (
        "view.workbench.action.share",
        "Share (copy)",
        "分享（复制）",
    ),
    (
        "view.workbench.share.note",
        "No share service or network channel: the entry copies the SQL to the clipboard.",
        "没有分享服务与联网通道：此入口把 SQL 复制到剪贴板。",
    ),
    (
        "view.workbench.action.qualify",
        "Qualify columns",
        "含表列名",
    ),
    (
        "view.workbench.qualify.note",
        "Rendering each column as table.column is the renderer's job; neither the core renderer nor the engine jar has such a switch yet, so the entry stays disabled.",
        "把列渲染成 表名.列名 是渲染器的职责；core 渲染器与引擎 jar 都还没有这个开关，因此此项保持禁用。",
    ),
    (
        "view.workbench.status.diff_opened",
        "Opened the diff tab.",
        "已打开差异页签。",
    ),
    (
        "view.workbench.status.diff_empty",
        "Nothing to compare: render a statement first.",
        "没有可对比的内容：请先解析预览。",
    ),
    (
        "view.workbench.status.shared",
        "SQL copied to the clipboard.",
        "SQL 已复制到剪贴板。",
    ),
    (
        "view.workbench.status.share_empty",
        "Nothing to share: render a statement first.",
        "没有可分享的内容：请先解析预览。",
    ),
    (
        "view.workbench.status.qualify_refused",
        "Qualifying columns needs the renderer: neither the core renderer nor the engine has a table-qualifier switch yet.",
        "含表列名需要渲染器支持：core 渲染器与引擎都还没有表名限定开关。",
    ),
    (
        "view.workbench.params.hint",
        "Editing a value writes it into the SQL; numbers and booleans stay bare, everything else is quoted.",
        "改动参数即写入 SQL；数字与布尔值裸写，其余按字符串加引号。",
    ),
    (
        "view.workbench.status.clipboard_missing",
        "The clipboard capability is not granted; importing from the clipboard is unavailable. Tick it in Settings › Plugins › Installed › this plugin's Permissions.",
        "未授予剪贴板能力，无法从剪贴板导入。可在 设置 › 插件 › 已安装 › 本插件的 Permissions 里勾选补授。",
    ),
    (
        "view.workbench.status.imported",
        "Imported {0} value(s) from the clipboard (not rebound).",
        "已从剪贴板导入 {0} 个值（未自动重绑定）。",
    ),
    (
        "view.workbench.status.import_failed",
        "Could not read the clipboard: {0}",
        "读取剪贴板失败：{0}",
    ),
    (
        "view.workbench.status.params_empty",
        "There are no parameter values to bind.",
        "没有可回填的参数值。",
    ),
    (
        "view.workbench.status.params_no_placeholder",
        "The SQL has no ? placeholder to rebind.",
        "SQL 中没有可回填的 ? 占位符。",
    ),
    (
        "view.workbench.status.rebound",
        "Parameters rebound into the SQL.",
        "参数已回填到 SQL。",
    ),
    (
        "view.workbench.status.rollback_refused",
        "A rollback plan needs the table's primary key; the workbench has no table metadata, so no plan is generated (use the rollback-plan command with a table description).",
        "回滚计划需要表的主键；工作台没有表元数据，因此不生成回滚（请用 rollback-plan 命令并给出表描述）。",
    ),
    // Statement picker and display switches (lane L45).
    ("view.workbench.statement", "Statement", "目标语句"),
    (
        "view.workbench.statement.note",
        "Switch which statement of this mapper the preview shows; parameters, dialect and display mode stay as they are.",
        "切换预览该 mapper 里的哪条语句；参数、方言与显示模式保持不变。",
    ),
    (
        "view.workbench.statement.none",
        "This mapper has a single statement.",
        "该 mapper 只有一条语句。",
    ),
    (
        "view.workbench.status.no_statements",
        "There is no mapper behind this render, so there is no statement to switch to.",
        "当前渲染不来自 mapper，没有可切换的语句。",
    ),
    (
        "view.workbench.status.statement_unknown",
        "No statement with id {0} in this mapper.",
        "该 mapper 里没有 id 为 {0} 的语句。",
    ),
    (
        "view.workbench.display.keyword_wrap",
        "Wrap at keywords",
        "关键字换行",
    ),
    (
        "view.workbench.display.keyword_wrap.note",
        "Display only: break the SQL before top-level keywords (SELECT/FROM/WHERE/…). The SQL itself is unchanged.",
        "仅影响显示：在每个顶层关键字（SELECT/FROM/WHERE/…）前断行，SQL 本身不变。",
    ),
    (
        "view.workbench.display.vertical",
        "One item per line",
        "竖向排列",
    ),
    (
        "view.workbench.display.vertical.note",
        "Display only: put each comma-separated item on its own line. The SQL itself is unchanged.",
        "仅影响显示：逗号分隔的每一项各占一行，SQL 本身不变。",
    ),
    // Parameter restoration keys (lane L2, docs/registration/L2.md).
    (
        "params.missing_positional",
        "Missing value for positional parameter '?'; left as placeholder.",
        "位置参数 '?' 缺少对应值，已保留占位符。",
    ),
    (
        "params.missing_named",
        "Missing value for named parameter ':name'; left as placeholder.",
        "命名参数 ':name' 缺少对应值，已保留占位符。",
    ),
    (
        "params.unknown_type",
        "Parameter type could not be determined; rendered as a string literal.",
        "无法确定参数类型，已按字符串字面量渲染。",
    ),
    (
        "params.unknown_date",
        "Value does not match a date/timestamp shape; rendered as a string literal.",
        "值不符合日期/时间戳形态，已按字符串字面量渲染。",
    ),
    (
        "params.boolean_literal_unsupported",
        "Dialect has no boolean literal; rendered 1/0.",
        "该方言无布尔字面量，已按 1/0 渲染。",
    ),
    (
        "params.date_quoted_fallback",
        "Dialect lacks ANSI typed date literals; rendered as a quoted string.",
        "该方言不支持 ANSI 类型日期字面量，已回落为引号字符串。",
    ),
    (
        "params.bytes_invalid",
        "Byte array value is not a valid byte list/hex string; rendered as a string.",
        "字节数组值不是合法字节列表/十六进制串，已按字符串渲染。",
    ),
    // Log parsing keys (lane L4, docs/registration/L4.md).
    (
        "log.entry.params_missing",
        "Fewer parameters than placeholders; not every '?' was restored.",
        "占位符多于参数，未能还原全部 '?'。",
    ),
    (
        "log.entry.params_unused",
        "More parameters than placeholders; extra values were ignored.",
        "参数多于占位符，多余参数未使用。",
    ),
    (
        "log.entry.sql_truncated",
        "SQL exceeded the parsing length limit and was truncated.",
        "SQL 超过解析长度上限被截断。",
    ),
    (
        "log.entry.multiline_unclosed",
        "A multi-line SQL block was not closed; the remaining text was kept.",
        "多行 SQL 块未闭合，已保留残句。",
    ),
    (
        "log.entry.raw_preserved",
        "The original line is kept in raw_line.",
        "原文已保留在 raw_line。",
    ),
    (
        "log.entry.sql_missing",
        "Error row: no SQL was produced.",
        "错误行，未产出 SQL。",
    ),
    (
        "log.unparsed.orphan_parameters",
        "A Parameters line has no matching Preparing line.",
        "Parameters 行没有对应的 Preparing。",
    ),
    (
        "log.unparsed.orphan_preparing",
        "A Preparing line has no parsable SQL.",
        "Preparing 行没有可解析的 SQL。",
    ),
    (
        "log.unparsed.unrecognized_sql",
        "The line looks like SQL but no log family recognised it.",
        "像 SQL 但没有家族能识别。",
    ),
    (
        "log.unparsed.sql_too_long",
        "The line is too long to parse.",
        "行文本过长，未解析。",
    ),
    // The MCP `render_logs` payload carries this in `message_keys` when the
    // text held no entry, so the calling agent reads it with no context from
    // this plugin's UI.
    (
        "log.parse.no_entries",
        "No log entry could be parsed from the text; check that it is a SQL log (MyBatis, p6spy or Hibernate format).",
        "这段文本里解析不出日志条目。请确认它是 SQL 日志（MyBatis、p6spy 或 Hibernate 格式）。",
    ),
    // SQL log panel tabs (lane L22, docs/registration/L22.md).
    ("view.logs.tab.logs", "SQL Logs", "SQL 日志"),
    ("view.logs.tab.log_to_sql", "Log → SQL", "日志 → SQL"),
    ("view.logs.tab.sql_to_java", "SQL → Java", "SQL → Java"),
    ("view.logs.tab.history", "SQL History", "SQL 历史"),
    // Fifth tab: the preview workbench, as the IntelliJ edition's "SQL 预览"
    // tab of the SQL Log tool window (lane L23).
    ("view.logs.tab.preview", "SQL Preview", "SQL 预览"),
    // Docked quick preview (lane L32). The three status texts are the IntelliJ
    // edition's own `log.dockedPreview.*` messages: empty / title / pinned, so
    // the pane reads the same on both platforms.
    (
        "view.logs.docked.empty",
        "Select a row to preview its SQL",
        "选中一行预览它的 SQL",
    ),
    (
        "view.logs.docked.title",
        "Preview (follows the selection)",
        "预览（跟随选中行）",
    ),
    (
        "view.logs.docked.pinned",
        "Edited — no longer following",
        "已编辑 — 不再跟随选中行",
    ),
    (
        "view.logs.docked.restore",
        "Restore and follow",
        "恢复并跟随",
    ),
    // Two input tabs (lane L33, docs/registration/L33.md).
    ("view.logs.tab.log_to_sql.convert", "Convert", "转换"),
    (
        "view.logs.tab.log_to_sql.read_clipboard",
        "Read from Clipboard",
        "从剪贴板读取",
    ),
    ("view.logs.tab.log_to_sql.clear_input", "Clear", "清空"),
    (
        "view.logs.tab.log_to_sql.hint_input",
        "Paste MyBatis log lines here (Preparing: / Parameters:), then click Convert.",
        "在此粘贴 MyBatis 日志（Preparing: / Parameters:），点「转换」。",
    ),
    (
        "view.logs.tab.log_to_sql.hint_result",
        "Restored SQL appears here; edit it freely before copying.",
        "还原后的 SQL 显示在此处，可直接改写后复制。",
    ),
    ("view.logs.tab.log_to_sql.copy", "Copy SQL", "复制 SQL"),
    (
        "view.logs.tab.log_to_sql.toggle_format",
        "Toggle Single/Multi-line",
        "压缩/多行切换",
    ),
    (
        "view.logs.tab.log_to_sql.clear_result",
        "Clear Result",
        "清空结果",
    ),
    (
        "view.logs.tab.log_to_sql.empty",
        "Please paste MyBatis log first",
        "请先粘贴 MyBatis 日志",
    ),
    (
        "view.logs.tab.log_to_sql.no_entry",
        "No SQL log lines found. Paste MyBatis (Preparing: / Parameters:), Hibernate (Hibernate:) or JdbcTemplate (Executing prepared SQL statement [...]) format logs.",
        "未解析到 SQL 日志行。请粘贴 MyBatis（Preparing: / Parameters:）、Hibernate（Hibernate:）或 JdbcTemplate（Executing prepared SQL statement [...]）格式的日志。",
    ),
    (
        "view.logs.tab.log_to_sql.clipboard_empty",
        "The clipboard holds no text",
        "剪贴板中没有文本",
    ),
    (
        "view.logs.tab.log_to_sql.clipboard_denied",
        "This build has no clipboard-reading capability (clipboard.read), so the clipboard cannot be read here. Tick it in Settings › Plugins › Installed › this plugin's Permissions.",
        "本构建未获得剪贴板读取能力（clipboard.read），无法读取剪贴板。可在 设置 › 插件 › 已安装 › 本插件的 Permissions 里勾选补授。",
    ),
    (
        "view.logs.tab.log_to_sql.converted",
        "Converted {0} statement(s)",
        "已转换 {0} 条 SQL",
    ),
    (
        "view.logs.tab.log_to_sql.unresolved",
        "{0} statement(s) still contain ? placeholders: parameter count does not match the log.",
        "{0} 条 SQL 仍含 ? 占位符：日志参数数量不匹配。",
    ),
    (
        "view.logs.tab.log_to_sql.copied",
        "SQL copied to clipboard",
        "SQL 已复制到剪贴板",
    ),
    ("view.logs.tab.sql_to_java.convert", "Convert", "转换"),
    (
        "view.logs.tab.sql_to_java.format",
        "Format SQL",
        "格式化 SQL",
    ),
    ("view.logs.tab.sql_to_java.clear_input", "Clear", "清空"),
    (
        "view.logs.tab.sql_to_java.hint_input",
        "Paste a SELECT statement here, then click Convert.",
        "在此粘贴 SELECT 语句，点「转换」生成 MyBatis-Plus 代码。",
    ),
    (
        "view.logs.tab.sql_to_java.hint_result",
        "Generated Java code appears here; edit it freely before copying.",
        "生成的 Java 代码显示在此处，可直接改写后复制。",
    ),
    ("view.logs.tab.sql_to_java.copy", "Copy Code", "复制代码"),
    (
        "view.logs.tab.sql_to_java.clear_result",
        "Clear Result",
        "清空结果",
    ),
    (
        "view.logs.tab.sql_to_java.format_label",
        "Wrapper form",
        "生成形态",
    ),
    (
        "view.logs.tab.sql_to_java.format_lambda",
        "Lambda (column refs)",
        "Lambda（列引用）",
    ),
    (
        "view.logs.tab.sql_to_java.format_string",
        "String column names",
        "字符串列名",
    ),
    (
        "view.logs.tab.sql_to_java.entity_label",
        "Entity class",
        "实体类名",
    ),
    (
        "view.logs.tab.sql_to_java.entity_hint",
        "Entity class (required, e.g. User)",
        "实体类名（必填，如 User）",
    ),
    (
        "view.logs.tab.sql_to_java.caller_label",
        "Caller class",
        "调用类",
    ),
    (
        "view.logs.tab.sql_to_java.caller_hint",
        "Caller class (e.g. UserService)",
        "调用类（如 UserService）",
    ),
    (
        "view.logs.tab.sql_to_java.return_label",
        "Result type",
        "返回类型",
    ),
    (
        "view.logs.tab.sql_to_java.return_hint",
        "Result type (e.g. List<User>)",
        "返回类型（如 List<User>）",
    ),
    (
        "view.logs.tab.sql_to_java.empty",
        "Please enter SQL first",
        "请先输入 SQL",
    ),
    (
        "view.logs.tab.sql_to_java.generated",
        "Generated MyBatis-Plus Java code",
        "已生成 MyBatis-Plus Java 代码",
    ),
    (
        "view.logs.tab.sql_to_java.fixed_lambda",
        "(this build always emits a Lambda chain; form / caller / result type only appear here)",
        "（本版固定生成 Lambda 链；形态/调用类/返回类型仅作提示）",
    ),
    (
        "view.logs.tab.sql_to_java.no_code",
        "No code generated",
        "未生成代码",
    ),
    (
        "view.logs.tab.sql_to_java.copied",
        "Java code copied to clipboard",
        "Java 代码已复制到剪贴板",
    ),
    (
        "view.logs.tab.history.keyword",
        "Search the captured log buffer…",
        "搜索已捕获的日志缓冲区…",
    ),
    ("view.logs.tab.history.search", "Search", "搜索"),
    (
        "view.logs.tab.history.empty",
        "Type a keyword to search the captured log buffer.",
        "输入关键字搜索已捕获的日志缓冲区。",
    ),
    (
        "view.logs.tab.history.no_match",
        "No matching lines.",
        "没有匹配的行。",
    ),
    ("view.logs.tab.history.count_suffix", "matches", "条命中"),
    ("view.logs.tab.history.source", "Source", "来源"),
    (
        "view.logs.tab.history.truncated",
        "Only the first matches are listed.",
        "只列出前若干条命中。",
    ),
    // Two-level history (parity with HistorySqlLogPanel): files first, then the
    // statements of the opened file.
    (
        "view.logs.tab.history.files_empty",
        "No history files yet. Logs are saved when you capture or open one.",
        "尚无历史文件；捕获或打开日志后会自动保存。",
    ),
    (
        "view.logs.tab.history.entries_empty",
        "This file has no statements to show.",
        "该文件没有可显示的 SQL。",
    ),
    (
        "view.logs.tab.history.search_files",
        "Search history files…",
        "搜索历史文件…",
    ),
    (
        "view.logs.tab.history.search_entries",
        "Search SQL / source…",
        "搜索 SQL / 源文件…",
    ),
    (
        "view.logs.tab.history.file_count_suffix",
        "statements",
        "条 SQL",
    ),
    (
        "view.logs.tab.history.files_count_suffix",
        "files",
        "个文件",
    ),
    ("view.logs.tab.history.back", "Back", "返回"),
    ("view.logs.tab.history.refresh", "Refresh", "刷新"),
    (
        "view.logs.tab.history.scroll_end",
        "Scroll to end",
        "滚动到底",
    ),
    (
        "view.logs.tab.history.preview_toggle",
        "Quick preview",
        "快速预览",
    ),
    (
        "view.logs.tab.history.preview_empty",
        "Select a statement to preview it here.",
        "选中一条 SQL 在此快速预览。",
    ),
    ("view.logs.tab.history.copy", "Copy SQL", "复制 SQL"),
    // E-13 (T-对齐原版 W3-9): the four history row actions added on top of
    // copy / preview / jump, plus the compare pane's own words.
    (
        "view.logs.tab.history.copy_time",
        "Copy timestamp",
        "复制时间戳",
    ),
    (
        "view.logs.tab.history.compare",
        "Compare with the previewed row",
        "与预览行比较",
    ),
    (
        "view.logs.tab.history.export",
        "Export this history…",
        "导出这份历史…",
    ),
    (
        "view.logs.tab.history.focus_template",
        "Focus by template",
        "按模板聚焦",
    ),
    (
        "view.logs.tab.history.compare_same",
        "same structure",
        "结构相同",
    ),
    (
        "view.logs.tab.history.compare_diff",
        "different structure",
        "结构不同",
    ),
    (
        "view.logs.tab.history.focus_chip",
        "template focus: {template}",
        "模板聚焦：{template}",
    ),
    (
        "view.logs.tab.history.export_empty",
        "nothing to export",
        "没有可导出的语句",
    ),
    ("view.logs.tab.history.jump_java", "Go to Java", "跳转 Java"),
    (
        "view.logs.tab.history.jump_xml",
        "Go to Mapper XML",
        "跳转 Mapper XML",
    ),
    (
        "view.logs.tab.history.open_preview",
        "Open in SQL preview",
        "在 SQL 预览中打开",
    ),
    // Lane L32: row fragments, toolbar entries and row actions the reference
    // panel has (duration unit, affected-row suffix, quick preview, community,
    // per-template focus and the two "send to an input tab" hand-offs).
    ("view.logs.row.duration_suffix", "ms", "ms"),
    ("view.logs.row.rows_suffix", "rows", "行"),
    ("view.logs.button.preview", "Quick preview", "快速预览"),
    ("view.logs.menu.sort_time", "Sort by time", "按时间排序"),
    ("view.logs.menu.settings_page", "Settings page…", "设置页…"),
    (
        "view.logs.menu.focus_template",
        "Focus by template",
        "按模板聚焦",
    ),
    (
        "view.logs.menu.send_sql_to_java",
        "Send to SQL\u{2192}Java",
        "发送到 SQL\u{2192}Java",
    ),
    (
        "view.logs.menu.send_log_to_sql",
        "Send to Log\u{2192}SQL",
        "发送到 日志\u{2192}SQL",
    ),
    ("view.logs.focus.template_prefix", "Template", "模板"),
    ("view.logs.button.community", "Community", "交流群"),
    ("view.logs.community.title", "Community", "微信交流"),
    // The community dialog's two QR cards, the reference CommunityDialog's
    // own wording (its `log.community.*` bundle keys).
    ("view.logs.community.author", "Author's WeChat", "作者微信"),
    (
        "view.logs.community.author_desc",
        "Scan to add the author and discuss using or developing the plugin. Mention \"SQL Visualizer\" in your friend request.",
        "扫码添加作者为朋友，欢迎交流插件使用与开发话题；加好友时请备注「SQL Visualizer」。",
    ),
    ("view.logs.community.group", "Community Group", "交流群"),
    (
        "view.logs.community.group_desc",
        "Scan to join the SQL Visualizer group. If the group QR code has expired, add the author's WeChat instead.",
        "扫码加入 SQL Visualizer 交流群；群码失效时可添加作者微信。",
    ),
    // The community entry's one-line guidance: this build has no QR asset to
    // render in a dialog, so the notification names where the codes live.
    (
        "view.logs.community.guide",
        "Scan the author's WeChat or the community group QR code on the project page. Both are time-limited; if the group code has expired, add the author and ask to be invited.",
        "扫码加作者微信或加入交流群，二维码在插件主页的「交流群」一节。两张都是限时码，群码失效时直接加作者微信，作者拉你进群。",
    ),
    // In-panel sheets (L2): the settings gear, the community entry and the
    // help entry open an overlay inside the log panel instead of only writing
    // to the Output channel. The settings sheet lists the current values; the
    // guide line points at the settings page because the platform exposes no
    // API to open it.
    ("view.logs.sheet.close", "Close", "关闭"),
    (
        "view.logs.settings.path_hint",
        "Change these in Settings \u{203a} Tools \u{203a} MyBatis SQL Visualizer \u{203a} SQL Logs.",
        "在 IDE 设置 \u{203a} 工具 \u{203a} MyBatis SQL Visualizer \u{203a} SQL 日志 中修改。",
    ),
    // List badges (L2): the reference prints `×N 同结构 N 条` and `疑似 N+1`.
    (
        "view.logs.badge.group",
        "{n} same structure",
        "同结构 {n} 条",
    ),
    (
        "view.logs.badge.n_plus_one_suspect",
        "Suspected N+1",
        "疑似 N+1",
    ),
    // SQL preview entry (L35a): the gutter button and the command's editor path.
    ("preview.gutter.tooltip", "Preview SQL", "预览 SQL"),
    // The wrapper chain's own icon (the reference's `gutter.tooltip`, which names
    // the Wrapper rather than the statement), and the annotation family's.
    (
        "preview.gutter.wrapper.tooltip",
        "Preview the SQL this Wrapper converts to",
        "预览该 Wrapper 转换的 SQL",
    ),
    (
        "preview.gutter.annotation.tooltip",
        "Preview the SQL of this annotation",
        "预览该注解的 SQL",
    ),
    // T-D308: the navigation icons beside the preview ones. They say where the
    // icon jumps — the other side of the mapper pair — not what it renders.
    (
        "nav.gutter.xml.tooltip",
        "Go to the mapper interface / its method",
        "跳转到 Mapper 接口 / 对应方法",
    ),
    (
        "nav.gutter.java.tooltip",
        "Go to the Mapper XML statement",
        "跳转到 Mapper XML 语句",
    ),
    // API 1.21 / 1.26 hover-card actions (`decorations.set-actionable`): the
    // markdown title and the actions on the card (first three as buttons, the
    // rest under "More Actions" in 1.26).
    ("cards.hover.title", "SQL statement", "SQL 语句"),
    ("cards.action.preview", "Preview SQL", "预览 SQL"),
    (
        "cards.action.goto",
        "Go to Mapper / XML",
        "跳转 Mapper / XML",
    ),
    ("cards.action.check", "Check SQL", "检查 SQL"),
    ("cards.action.perf_advice", "Performance Advice", "性能建议"),
    ("cards.action.explain", "Explain", "执行计划"),
    // API 1.21 console links (`host::set-console-links`): the tooltip on a
    // clickable console line, and the command's own failure titles.
    (
        "console.link.preparing.tooltip",
        "Click to preview this statement",
        "点击预览该语句",
    ),
    (
        "console.link.parameters.tooltip",
        "Click to fill this statement's values in",
        "点击为该语句填入参数",
    ),
    (
        "console_sql.no_line",
        "Nothing to preview",
        "没有可预览的内容",
    ),
    (
        "console_sql.parameters_only",
        "Click the Preparing line first",
        "请先点击 Preparing 行",
    ),
    (
        "console_sql.not_sql",
        "Not a MyBatis SQL line",
        "不是 MyBatis 的 SQL 行",
    ),
    ("nav.goto.failed.title", "Jump failed", "跳转失败"),
    (
        "nav.goto.not_indexed",
        "The counterpart is not indexed yet; try again in a moment",
        "对端文件尚未索引完成，稍后再试",
    ),
    (
        "nav.goto.pending.title",
        "Jump is not ready yet",
        "跳转暂不可用",
    ),
    ("nav.goto.retry", "Retry", "重试"),
    (
        "nav.goto.unresolved",
        "This position names nothing to jump to",
        "这个位置没有可跳转的目标",
    ),
    (
        "preview.error.no_input",
        "Nothing to preview: pass a mapper path, `path#statement` or SQL text, or open a file in the editor.",
        "没有可预览的内容：请传入 Mapper 路径、`路径#语句` 或 SQL 文本，或在编辑器中打开文件。",
    ),
    (
        "preview.error.editor_unreadable",
        "The current editor cannot be read (editor.read is missing or the document is stale); pass the SQL or a mapper path as the command argument instead.",
        "无法读取当前编辑器（缺少 editor.read 或文档已过期）；请改用命令参数传入 SQL 或 Mapper 路径。",
    ),
    // Diff-tab preview (the reachable "pop out into a window" path).
    ("preview.diff.left", "Original", "原文"),
    ("preview.diff.right", "SQL", "SQL"),
    ("preview.diff.title", "SQL preview", "SQL 预览"),
    (
        "preview.diff.empty_sql",
        "Nothing to preview: the statement did not render to SQL",
        "没有可预览的 SQL：该语句没有渲染出 SQL",
    ),
    // Hover SQL preview (L37): card titles, counts and notices. Core render
    // reasons stay as `[message_key] detail`, the workbench convention.
    ("hover.title.sql", "SQL", "SQL"),
    ("hover.title.fragment", "SQL fragment", "SQL 片段"),
    ("hover.title.resultmap", "Result map", "结果映射"),
    ("hover.title.method", "mapper method", "Mapper 方法"),
    (
        "hover.fragment.used_prefix",
        "Included in this file:",
        "本文件内被 include：",
    ),
    ("hover.fragment.used_suffix", "time(s)", "次"),
    ("hover.resultmap.type_prefix", "Maps to", "映射到"),
    ("hover.resultmap.extends_prefix", "Extends", "继承自"),
    (
        "hover.resultmap.used_prefix",
        "Used by statements in this file:",
        "本文件内被语句引用：",
    ),
    (
        "hover.sql.truncated_prefix",
        "SQL truncated; showing the first",
        "SQL 已截断，仅显示前",
    ),
    ("hover.sql.truncated_suffix", "characters", "个字符"),
    ("hover.java.ambiguous_prefix", "Found", "找到"),
    (
        "hover.java.ambiguous_suffix",
        "candidate mapper statements; cannot choose one.",
        "处候选 Mapper 语句，无法确定唯一一条。",
    ),
    // Capture start (lane A): the sandbox gives the plugin a WebSocket client
    // only, so the agent has to be running before the plugin can dial it. A
    // refused dial is a waiting state, and `{port}` is filled in by the caller.
    (
        "capture.start.waiting",
        "Capture started; waiting for the target application to start (port {port})",
        "已开始捕获，等待目标应用启动（端口 {port}）",
    ),
    // Lane disconnect-rewait: the socket that had connected went away (the
    // target application was killed). Same state as the sentence above — the
    // panel waits on the same ladder — but a different cause, and a reader who
    // is told "waiting for it to start" would go looking for a start that
    // already happened.
    (
        "capture.start.disconnected",
        "The capture connection went away; waiting for the target application to come back (port {port})",
        "捕获连接已断开，正在等待目标应用重新启动（端口 {port}）",
    ),
    (
        "capture.start.connected",
        "Connected to the target application (port {port})",
        "已接入目标应用（端口 {port}）",
    ),
    // Lane capture-port-range: the agent binds the first free port of the window
    // its `port=` starts, so "connected" can be on a neighbour of the port the
    // manifest pins. Both sentences name the window, because "port 17891" alone
    // reads like a typo when every other surface says 17890.
    (
        "capture.start.deferred",
        "Port {first} is taken by something else, so capture moved to {port} (the agent takes the first free port in {first}–{last})",
        "端口 {first} 被别的进程占用，已顺延到 {port}（agent 会在 {first}–{last} 里取第一个空闲端口）",
    ),
    // The same move in the other direction: the scan started above the port the
    // manifest pins and fell back down to it. Nothing was taken; the window was
    // simply empty.
    (
        "capture.start.deferred.backward",
        "Nothing answered on {first}, so capture fell back to {port} (the port the agent manifest pins)",
        "端口 {first} 上没有服务，已回退到 {port}（agent 清单里钉的端口）",
    ),
    // B1 (2026-12-11): the scan now probes the port the manifest pins **first**,
    // so "the setting says one thing and the agent answers on 17890" is the
    // ordinary reading rather than a fallback. Neither other sentence fits it:
    // nothing was taken, and nothing "fell back" — the pinned port simply wins.
    (
        "capture.start.deferred.pinned",
        "Capture is on port {port}, the port the agent manifest pins; `capture.port` says {first}, so the plugin tries {port} first and only then the window from {first}",
        "已连上 agent 清单里钉的端口 {port}；`capture.port` 写的是 {first}，所以插件先试 {port}，再试 {first} 起的窗口",
    ),
    (
        "capture.start.range_busy",
        "No agent answered on ports {first}–{last} (the whole window was tried): free a port in it, or move both `capture.port` and the agent's `port=` to another 10-port window",
        "端口 {first}–{last} 上都没有本插件的 agent（整个窗口已试过）：腾出窗口内任一端口，或把 `capture.port` 与 agent 的 `port=` 一起改到另一个 10 端口窗口",
    ),
    // Lane agent-hello-gate: a candidate answered the WebSocket upgrade and then
    // said nothing. "Connected" would be a lie — the socket is up and no
    // statement will ever arrive on it — so this sentence names the difference:
    // something **is** there, it simply is not this plugin's agent.
    (
        "capture.not_our_agent",
        "Port {port} answers, but it never said HELLO: that listener is not this plugin's SQL capture agent",
        "端口 {port} 上有服务在应答，但它没有回捕获握手（HELLO），不是本插件的 SQL 捕获 agent",
    ),
    // Lane capture-budget: the automatic start skipped its dial on purpose
    // because the host's time budget was already spent. A wait, not a failure —
    // the panel's retry ladder finishes the job — so the text says which round
    // was skipped instead of reading like an error.
    (
        "capture.start.budget",
        "Automatic start skipped this round: the port probe already used up the time the host allows, so the plugin did not dial; the panel keeps retrying on a 2 s → 10 s backoff",
        "本轮自动启动已跳过：端口探测已用掉宿主允许的时间预算，本次没有拨号；面板会按 2 秒 → 10 秒的退避继续重试",
    ),
    // A dial the host refused for a missing capability: waiting cannot fix it,
    // so the message names the capability and the fallback that still works.
    (
        "capture.start.denied",
        "Enhanced capture is unavailable: the {capability} permission was not granted. Tick it in Settings › Plugins › Installed › this plugin's Permissions (any time), or paste console logs into the \"Log to SQL\" tab to restore them without any permission.",
        "增强捕获不可用：未授予 {capability} 权限。在 设置 › 插件 › 已安装 › 本插件的 Permissions 里勾选即可随时补授；或直接把控制台日志粘进「日志转 SQL」页签还原（无需任何权限）。",
    ),
    // Lane W17: `log.enhancedCapture` is now a real switch, so "off" is a
    // state the command has to explain instead of dialling anyway.
    (
        "capture.start.setting_off",
        "Enhanced capture is off in Settings, so capture runs on the log-file fallback and does not dial the agent",
        "设置页的「增强捕获」是关闭的，本次捕获走日志文件回落，不会去拨 agent 端口",
    ),
    (
        "capture.start.setting_off_hint",
        "Turn on Settings › SQL Log › Enhanced capture for the agent channel (a point-in-time run works too: capture-start still reads the row)",
        "想走 agent 通道请在 设置 › SQL 日志 › 增强捕获 打开该项（改了即刻生效，下次 capture-start 就按新值走）",
    ),
    // Lane capture-auto-arm-fix: a retry beat that fired but could not dial.
    // The beat used to swallow this, so the ladder stopped with nothing in any
    // log; the WARN body is this sentence, and the host's own error rides the
    // Output tab (see `capture::retry::on_timer`).
    (
        "capture.start.retry_failed",
        "The retry beat fired but could not dial; the wait stays, but this tick did not finish",
        "重试拍子已触发但没能拨号；等待态仍在，但这一拍没走完",
    ),
    // Lane W17: the status bar's current-channel segment. The effective value
    // is `stored && granted`, so "not granted" is its own state, never "on".
    (
        "view.logs.status.channel_agent",
        "Enhanced: agent channel",
        "增强捕获：agent 通道",
    ),
    (
        "view.logs.status.channel_log",
        "Enhanced: log-file fallback",
        "增强捕获：未连接，走日志回落",
    ),
    (
        "view.logs.status.channel_denied",
        "Enhanced: not granted, using the log fallback",
        "增强捕获：未授权，当前走日志回落",
    ),
    (
        "view.logs.status.channel_action",
        "Grant the permission",
        "去授权",
    ),
    // API 1.21: the Run console is a capture source of its own — the one the
    // user does not have to set up (no logback file, no agent).
    (
        "view.logs.status.channel_run_console",
        "Enhanced: Run console",
        "增强捕获：运行控制台",
    ),
    // Why the console source is not feeding. Each is a state the plugin really
    // reaches; none is an error dialog, because capture keeps working through
    // the other paths.
    (
        "capture.run.denied",
        "Run console capture is off: the run.output permission was declined. Grant it in Settings › Plugins, or keep using the log file or the agent.",
        "运行控制台捕获未启用：run.output 权限被拒绝。可在「设置 › 插件」里授权，或继续用日志文件 / agent。",
    ),
    (
        "capture.run.failed",
        "Run console capture could not subscribe; this host may predate API 1.21. The log-file and agent paths still work.",
        "运行控制台捕获订阅失败；本机宿主可能早于 API 1.21。日志文件与 agent 两条路径仍然可用。",
    ),
    // Lane capture-auto-on-run: the switch authorises, the project's run starts.
    // Without the console grant there is no run signal at all, so the automatic
    // start has to fall back to "wait for the application" — and say so, because
    // an unexplained wait reads as a bug (plan §4.6, R1).
    (
        "capture.run.no_run_signal",
        "Run console capture is not available ({capability}), so the plugin cannot tell when the project starts running. 「Start capturing when the project runs」 therefore falls back to waiting for the application: start the app after this, or grant run.output in Settings › Plugins › Permissions.",
        "运行控制台捕获不可用（缺 {capability}），插件拿不到「工程已运行」的信号。因此「工程运行时自动开始监听」降级为提前进入等待：稍后启动应用即可，或在「设置 › 插件 › Permissions」里授予 run.output 后自动切回。",
    ),
    // The console source follows the capture button since this lane: a stop stops
    // the console rows too. Said where the source is named, so the state is not a
    // surprise.
    (
        "capture.run.gated",
        "Run console capture follows the capture button: no console text reaches the list while capture is off.",
        "运行控制台捕获跟随「捕捉」按钮：捕获关闭期间，控制台输出不会进列表。",
    ),
    (
        "capture.run.waiting",
        "Run console: subscribed, waiting for a run configuration to start. Output is only delivered for trusted projects.",
        "运行控制台：已订阅，等待运行配置启动。仅受信任的工程才会投递输出。",
    ),
    (
        "capture.run.receiving",
        "Run console: reading the run output.",
        "运行控制台：正在读取运行输出。",
    ),
    // Stopping while nothing is attached but the plugin is still waiting: the
    // generic "no WebSocket is open" reads like a mistake, because the user did
    // start capture and is now stopping it.
    (
        "capture.stop.waiting",
        "Stopped waiting for the target application",
        "已停止等待目标应用",
    ),
    // Capture status and dial failures (T-D306 §3). The commands print these
    // as `-- <sentence> [key]` in the Output channel, so each entry has to read
    // as a status line on its own; before this the bracket held the only text
    // the user could see.
    (
        "capture.status.not_connected",
        "No capture connection is open: the plugin is not receiving SQL from any application",
        "当前没有打开的捕获连接，插件没有在接收任何应用发来的 SQL",
    ),
    (
        "capture.status.file_hint",
        "No live capture? Read an exported console log with capture-open-log <log path>",
        "没有实时捕获时，可以用 capture-open-log <日志路径> 直接读一份导出的控制台日志",
    ),
    (
        "capture.open_log.no_entries",
        "No SQL statement was found in this log file",
        "这份日志里没有找到 SQL 语句",
    ),
    (
        "capture.open_log.page_limited",
        "The log holds more entries than the panel buffer; raise logs.pageSize to load more",
        "日志条数超过面板缓冲上限，调大 logs.pageSize 可以载入更多",
    ),
    (
        "capture.poll.not_connected",
        "No capture connection is open, so this poll had nothing to fetch",
        "没有打开的捕获连接，这次轮询没有事件可拉取",
    ),
    (
        "capture.view.unavailable",
        "The SQL log view could not be opened",
        "打不开 SQL 日志面板",
    ),
    (
        "capture.port.invalid",
        "The port is not usable: give a whole number between 1 and 65535",
        "端口不可用：请填 1 到 65535 之间的整数",
    ),
    (
        "capture.port.guidance",
        "Start the target application with the agent's port set (port=17890); the agent refuses port 0",
        "启动目标应用时带上 agent 端口（形如 port=17890），agent 不接受 0 端口",
    ),
    // B3 (2026-12-11): the agent's port is not a setting — the host injects it
    // from `[[contributes.javaAgents]] args` as a static `port=17890`. A
    // `capture.port` that disagrees therefore dials a port the agent never binds,
    // and the only symptom is "nothing is listening" against a port nobody
    // pinned. Naming both numbers is the whole point.
    (
        "capture.port.pinned",
        "The agent's port is pinned to {default} in the plugin manifest, but `capture.port` is {port}: the plugin tries {default} first and then the window from {port}. If capture never connects, set `capture.port` back to {default} or start the agent with `port={port}`",
        "agent 的端口在插件清单里钉死为 {default}，但 `capture.port` 写的是 {port}：插件会先试 {default}，再试 {port} 起的窗口。如果一直连不上，请把 `capture.port` 改回 {default}，或让 agent 用 `port={port}` 启动",
    ),
    (
        "capture.start.already_connected",
        "A capture connection is already open; stop it before starting another",
        "已经有一个捕获连接在跑，先停止再重新开始",
    ),
    (
        "capture.stop.not_connected",
        "No capture connection is open, so there was nothing to stop",
        "当前没有打开的捕获连接，没有需要停止的连接",
    ),
    (
        "capture.ws.bad_url",
        "The capture address is malformed; it must look like ws://127.0.0.1:17890/mpsv",
        "捕获地址格式不对，应形如 ws://127.0.0.1:17890/mpsv",
    ),
    (
        "capture.ws.too_many",
        "The WebSocket budget is used up; close one capture connection before opening another",
        "WebSocket 连接数已用满，先关掉一个再开新的",
    ),
    (
        "capture.ws.host_error",
        "The host refused the WebSocket call; the detail on this line carries the host's reason",
        "宿主拒绝了这次 WebSocket 调用，原因见这一行后面的明细",
    ),
    (
        "capture.ws.give_up",
        "Reconnect attempts are used up; start capture again once the application is up",
        "重连次数已用完，等应用起来后重新开始捕获",
    ),
    (
        "capture.agent.config_watchdog",
        "The agent stopped by itself: no CONFIG frame arrived within 15 seconds",
        "agent 自己停了：15 秒内没收到 CONFIG 帧",
    ),
    // P22: a view push the host refused (`unknown WebSocket connection`) is
    // logged, never reported — the command it followed had already succeeded.
    // The English text is the whole line; the host log carries no locale.
    (
        "view.push.degraded",
        "The view push was refused; the page re-asks for its state on its next handshake",
        "视图推送被拒；页面下一次握手会重新取一次状态",
    ),
    // Command output (T-D306 §3): the argument helpers, the byte cap and the
    // empty-result notes. `render_log.*` and `render_xml.*` sit here because
    // they are reported by the same `-- error [key]: detail` path.
    (
        "cmd.arg.missing",
        "This command needs an argument",
        "这条命令需要参数",
    ),
    (
        "cmd.arg.empty",
        "The argument is empty; give a value",
        "参数是空的，请给出实际内容",
    ),
    // A `projectView.context` command with neither an argument nor a selection:
    // the two ways the host can name a file are both empty, so the sentence says
    // both of them instead of only "this command needs an argument".
    (
        "cmd.arg.missing_selection",
        "This command needs a value: give it as the argument, or select a file in the project tree and run the command from its context menu",
        "这条命令需要一个值：要么在参数里给出，要么在工程树里选中文件后用右键菜单执行",
    ),
    (
        "cmd.arg.title",
        "This command needs an argument",
        "这条命令需要参数",
    ),
    ("cmd.failed.title", "Command failed", "命令执行失败"),
    // The progress title while a whole log is read, parsed and pushed in one
    // command (the work runs inside a task so the host does not meter it
    // against one call's fuel).
    (
        "capture.open_log.task",
        "Opening capture log",
        "正在打开捕获日志",
    ),
    // The three size refusals answer with this instead of the line above:
    // nothing broke, the file is just bigger than one call can take.
    (
        "cmd.file.too_big.title",
        "File too large — not opened",
        "文件太大，没有打开",
    ),
    ("cmd.permission.title", "Permission needed", "需要一项权限"),
    ("cmd.permission.action", "Open permissions", "打开权限面板"),
    (
        "cmd.open_permissions.unavailable",
        "Settings could not be opened at the plugin's permissions; open Settings › Plugins › Installed › Permissions instead",
        "无法在设置里打开本插件的权限面板；请走 设置 › 插件 › 已安装 › Permissions",
    ),
    // API 1.26 `engine-approve-program` (window command; the host prompts only
    // from a command or user action). The three non-ready states reuse the
    // engine-side `engine.program.*` keys so the wording never drifts.
    (
        "cmd.engine_approve_program.ready",
        "Java is already approved and matches the recorded executable; the engine can start.",
        "Java 已批准且与记录的可执行文件一致，引擎可以启动。",
    ),
    (
        "cmd.engine_approve_program.approved",
        "Java on PATH was approved; the engine can start now.",
        "已批准 PATH 上的 Java，引擎现在可以启动。",
    ),
    (
        "cmd.engine_approve_program.not_found",
        "java was not found on PATH; install a JDK, make sure java is on the IDE's PATH, then run \"Approve Java for engine\" again.",
        "PATH 上找不到 java；请安装 JDK 并让 IDE 的 PATH 能找到 java，再运行「批准 Java 作为引擎程序」。",
    ),
    (
        "cmd.engine_approve_program.cancelled",
        "Approval was cancelled; the engine stays unavailable and plain-text mode continues to work.",
        "已取消批准；引擎仍不可用，纯文本模式继续可用。",
    ),
    (
        "cmd.engine_approve_program.unavailable",
        "Approval could not be requested; check the `process:java` permission and try again.",
        "无法发起批准请求；请检查 process:java 权限后重试。",
    ),
    (
        "cmd.file.unreadable",
        "The file could not be read; check that the path is inside the project and is a text file",
        "文件读不出来，请确认路径在工程内，且是文本文件",
    ),
    // The read gate (`common::MAX_READ_BYTES`): a file the plugin will not load
    // whole. The sentence cannot carry the numbers — a translation is fixed
    // text, and the file's size is only known at the call — so the two numbers
    // go to the Output line as the error's detail and the sentence carries what
    // a bare "too large" leaves out: *why* (the IDE restarts the plugin) and
    // what to do instead. Both alternatives are things the user can do right
    // now with the file in front of them; neither needs a setting or a rebuild.
    (
        "cmd.file.too_large",
        "This file is too large to load in one piece: the plugin reads at most 32 MiB, because a bigger file takes its memory past what the IDE allows and the IDE then restarts the plugin, dropping every index and the log panel. Select just the part you need in the editor and run the command on that, or export the log in time ranges and open one range at a time.",
        "这个文件太大，插件不会整份读进来：上限是 32 MiB，再大的文件会把插件内存顶过 IDE 允许的上限，IDE 就会重启插件，索引和 SQL 日志面板全部丢失。请在编辑器里只截取需要的那一段再对它执行命令；如果是日志，按时间段分段导出，一次打开其中一段。",
    ),
    // The host's own read ceiling. Distinct from the sentence above on purpose:
    // that one is the plugin's memory gate, this one is the IDE refusing to hand
    // the bytes over at all — and its raw error says "unreadable", which sends
    // people looking at the path instead of the size.
    (
        "cmd.file.host_limit",
        "This file is larger than the 16 MiB the IDE lets a plugin read in one go, so it was not opened. That ceiling belongs to the IDE, not to the plugin. Select just the part you need in the editor and run the command on that, or export the log in time ranges and open one range at a time.",
        "这个文件超过了 IDE 允许插件单次读取的 16 MiB，所以没有打开。这个上限是 IDE 定的，插件改不了。请在编辑器里只截取需要的那一段再对它执行命令；如果是日志，按时间段分段导出，一次打开其中一段。",
    ),
    // `capture-open-log` on a source file: the command reads logs, and a
    // `.java` loaded as one used to be "parsed" into SQL (lane history-sql-
    // source). The sentence names what to point it at instead, so the refusal
    // is actionable rather than a bare "no".
    //
    // It names the menu item by its manifest title (`plugin.toml` `Open Capture
    // Log`, `locales/zh-CN.json` 「打开捕获日志」), not by a menu path: the old
    // wording said 「捕捉 › 打开日志」 — a top-level menu that never existed and
    // an item name that is not the one in the tree, so the reader could not
    // follow it. `the_source_file_refusal_names_the_menu_item_it_points_at`
    // reads both titles out of the manifest and the locale file, so a rename
    // there fails here instead of shipping a sentence that points nowhere.
    (
        "cmd.open_log.source_file",
        "This is a source file, not an exported console log. SQL Logs reads exported logs (MyBatis `Preparing:`/`Parameters:`, Hibernate, p6spy, JdbcTemplate): point Open Capture Log at the run console's output file instead.",
        "这是一个源码文件，不是导出的控制台日志。「SQL 日志」读的是导出的日志文件（MyBatis 的 `Preparing:`/`Parameters:`、Hibernate、p6spy、JdbcTemplate 等）：请对应用运行时导出的日志文件执行「打开捕获日志」。",
    ),
    // `check-sql` / `perf-advice` on a source file: both used to analyse the
    // Java text and report success (`class: UNKNOWN`, `score: 0 (low)`), which
    // reads as "checked, nothing wrong". The sentence names the alternative, so
    // the refusal is a next step rather than a bare "no".
    (
        "cmd.source_file.not_sql",
        "This is a source file, not SQL text. Check SQL and Performance Advice read SQL statements or a `.sql` file: run them on the statement file, or use SQL Preview to render the SQL from a Wrapper first.",
        "这是一个源码文件，不是 SQL 文本。「检查 SQL」和「性能建议」分析的是 SQL 语句或 `.sql` 文件：请在 SQL 文件上执行，或先用「SQL 预览」从 Wrapper 生成 SQL。",
    ),
    // The mapper XML case: the SQL *is* there, it just has to be rendered before
    // a text-level check can read it. Saying "not SQL" would be wrong.
    (
        "cmd.mapper_xml.not_sql",
        "This is a mapper XML, not SQL text: the SQL is inside it. Render it first (Render Mapper XML) and check the rendered statements.",
        "这是一个 mapper XML，不是 SQL 文本：SQL 在它里面。请先用「渲染 Mapper XML」展开，再检查展开后的语句。",
    ),
    // `generate-crud` on a Java class that is not a MyBatis-Plus entity. The
    // reference hides its action for exactly these classes (`isMpEntity`), so
    // the refusal explains what would make it one instead of "invalid JSON".
    (
        "cmd.crud.not_entity",
        "This is not a MyBatis-Plus entity class, so there is no table to generate from. Generate CRUD reads @TableName / @TableId / @TableField / @TableLogic / @Version; for a bare table description use the JSON form instead.",
        "这不是 MyBatis-Plus 实体类，没有可生成的表。「生成 CRUD」读的是 @TableName / @TableId / @TableField / @TableLogic / @Version；只有表结构时请改用 JSON 形式。",
    ),
    (
        "cmd.crud.no_fields",
        "This entity has no field that maps to a column, so there is nothing to generate. Only instance fields become columns: static, transient and collection fields are skipped.",
        "这个实体没有可映射成列的字段，无法生成。只有实例字段会成为列：static、transient 与集合字段会被跳过。",
    ),
    (
        "cmd.project.missing",
        "No project is open in this window; open one before running this command",
        "这个窗口没有打开任何工程，先打开一个工程再执行这条命令",
    ),
    (
        "cmd.json.invalid",
        "The JSON argument could not be parsed; check its shape and quoted strings",
        "JSON 参数解析不了，请检查结构与引号",
    ),
    (
        "cmd.output.truncated",
        "The output was truncated at 200 KB; narrow the input to see the rest",
        "输出超过 200 KB 被截断，缩小输入范围才能看到剩下的内容",
    ),
    (
        "render_log.no_entries",
        "No SQL entry could be parsed from this log",
        "这份日志里解析不出 SQL 条目",
    ),
    (
        "render_log.page_limited",
        "Only the first `logs.pageSize` entries are shown; raise logs.pageSize for more",
        "只显示前 `logs.pageSize` 条，想看更多请调大该设置",
    ),
    // `render-log` on a source file. It used to answer `entries: 0` — a report
    // shaped like a successful read of a log with no SQL in it, so nobody could
    // tell the file had never been a log.
    (
        "render_log.source_file",
        "This is a source file, not an exported console log. Render SQL Log reads exported logs (MyBatis `Preparing:`/`Parameters:`, Hibernate, p6spy, JdbcTemplate): point it at the run console's output file instead.",
        "这是一个源码文件，不是导出的控制台日志。「还原 SQL 日志」读的是导出的日志文件（MyBatis 的 `Preparing:`/`Parameters:`、Hibernate、p6spy、JdbcTemplate 等）：请指向应用运行时导出的日志文件。",
    ),
    // `generate-crud` on an entity whose parent class the index could not hand
    // over: the column list may be short, and silence would present it as whole.
    (
        "generate_crud.unread_parent",
        "an ancestor class could not be read, so the columns it declares may be missing here",
        "父类读不出来，它声明的列可能缺失",
    ),
    // `open-workbench` deliberately leaves the SQL box empty for a non-SQL file.
    // The box has no way to say why, so Output does.
    (
        "open_workbench.not_sql",
        "The SQL box was left empty: the file you picked is not SQL. Open Workbench shows SQL text — use Render Mapper XML or SQL Preview to turn an XML or a Wrapper into statements first.",
        "SQL 输入框留空：选中的文件不是 SQL。「打开工作台」展示的是 SQL 文本——请先用「渲染 Mapper XML」或「SQL 预览」把 XML / Wrapper 变成语句。",
    ),
    (
        "render_xml.no_statements",
        "No statement to render: the mapper holds none, or the id in the argument matches none",
        "没有可渲染的语句：mapper 里没有语句，或参数里的语句 id 对不上",
    ),
    (
        "check_sql.no_sql",
        "No SQL text was found to check",
        "没有找到要检查的 SQL 文本",
    ),
    // SQL suppression rules (lane E): the declared dialog `sqlv-suppress`.
    // Wording follows the reference bundle's `log.suppress.*` keys.
    (
        "view.suppress.manage",
        "Manage suppress rules…",
        "管理屏蔽规则…",
    ),
    (
        "view.suppress.title",
        "Manage SQL Suppress Rules",
        "管理 SQL 屏蔽规则",
    ),
    ("view.suppress.list_title", "Rules", "屏蔽规则"),
    ("view.suppress.add", "Add", "新增"),
    ("view.suppress.add_confirm", "Confirm Add", "确认新增"),
    ("view.suppress.cancel_add", "Cancel", "取消"),
    ("view.suppress.delete", "Delete", "删除"),
    ("view.suppress.clear", "Clear All", "清空"),
    ("view.suppress.close", "Close", "关闭"),
    (
        "view.suppress.empty",
        "No suppress rules yet",
        "还没有屏蔽规则",
    ),
    (
        "view.suppress.add_hint",
        "Paste SQL on the right, then click Confirm Add (matching is on whitespace-normalized text).",
        "在右侧粘贴 SQL 后点「确认新增」（按空白归一后的文本匹配）。",
    ),
    (
        "view.suppress.selected_hint",
        "Select a rule on the left to see its SQL.",
        "在左侧选择一条规则查看 SQL。",
    ),
    (
        "view.suppress.hit_count",
        "Intercepted {n} time(s)",
        "已拦截 {n} 次",
    ),
    (
        "view.suppress.structure_on",
        "Disable structure match",
        "关闭结构匹配",
    ),
    (
        "view.suppress.structure_off",
        "Enable structure match",
        "开启结构匹配",
    ),
    (
        "view.suppress.structure_all",
        "Structure-match all",
        "全部按结构匹配",
    ),
    (
        "view.suppress.structure_badge",
        "structure match",
        "结构匹配",
    ),
    (
        "view.suppress.clear_confirm",
        "Delete all {n} suppress rules?",
        "确定删除全部 {n} 条屏蔽规则？",
    ),
    ("view.suppress.clear_yes", "Delete All", "确认清空"),
    ("view.suppress.clear_no", "Cancel", "取消"),
    (
        "view.suppress.note",
        "Rules hide rows at display time: matching statements leave the list, copy and export, but stay in the buffer and the SQL history, so removing a rule shows them again.",
        "规则即时生效，只过滤显示：命中的 SQL 不再出现在列表、复制与导出结果里，但仍留在缓冲与 SQL 历史中，删掉规则后重新显示。",
    ),
    (
        "view.suppress.status.added",
        "Rule added.",
        "已新增屏蔽规则。",
    ),
    (
        "view.suppress.status.duplicate",
        "A rule for this SQL already exists.",
        "该 SQL 的屏蔽规则已存在。",
    ),
    (
        "view.suppress.status.blank",
        "Paste SQL on the right first.",
        "请先在右侧粘贴 SQL。",
    ),
    (
        "view.suppress.status.limit",
        "Suppress rule limit reached ({n}). Remove unused rules first.",
        "屏蔽规则已达上限（{n}），请先删除不再使用的规则。",
    ),
    (
        "view.suppress.status.deleted",
        "Rule deleted; the buffered rows it hid are shown again.",
        "已删除规则；它隐藏的缓冲条目已重新显示。",
    ),
    (
        "view.suppress.status.cleared",
        "All suppress rules deleted.",
        "已清空全部屏蔽规则。",
    ),
    (
        "view.suppress.status.structure_on",
        "Structure match on: SQL of the same shape with different parameter values is suppressed too.",
        "已开启结构匹配：参数值不同的同形状 SQL 也会被屏蔽。",
    ),
    (
        "view.suppress.status.structure_off",
        "Structure match off: exact match only (whitespace and a trailing semicolon normalised).",
        "已关闭结构匹配：仅按精确匹配（空白与尾部分号已归一）。",
    ),
    // Lane F: the three sources that had a renderer but no entry — statement
    // annotations, iBatis 2 `<sqlMap>` and MyBatis-Plus wrappers. These keys
    // were already produced by `core::annotation`, `core::ibatis` and
    // `analyze::wrapper`; until the wiring they could not reach a reader.
    (
        "preview.error.annotation_class_unknown",
        "No Java class of that name is in the project index",
        "项目索引里没有找到该名称的 Java 类",
    ),
    // A statement annotation is there but unreadable, or there is no source in
    // this text at all. The two used to share `annotation.not_found`, which told
    // every MyBatis-Plus service (no annotation anywhere in the file) that its
    // `@Select` lacked a string value — a fault it does not have.
    (
        "annotation.not_found",
        "This statement annotation has no string literal for its value",
        "这条语句注解没有字符串字面量值（Provider 类或常量表达式无法还原）",
    ),
    (
        "preview.no_sql",
        "No previewable SQL here: neither a MyBatis-Plus wrapper chain nor a @Select / @Insert / @Update / @Delete annotation",
        "这里没有可预览的 SQL：既没有 MyBatis-Plus 的 Wrapper 链，也没有 @Select / @Insert / @Update / @Delete 注解",
    ),
    (
        "annotation.method.not_found",
        "That method carries no statement annotation",
        "该方法上没有可渲染的语句注解",
    ),
    (
        "annotation.method.required",
        "Several annotated statements; name the method or put the caret in one",
        "有多个注解语句，请指定方法名或把光标放进其中一个",
    ),
    (
        "annotation.method.ambiguous",
        "The annotated overloads cannot be told apart by name",
        "同名重载都带注解，仅凭方法名无法区分",
    ),
    // XML mapper rendering (T-D305 §2). The preview pane prints a note as
    // `[key] <translated sentence>`, so every key `core/xml/*` can raise needs
    // a sentence that says why this part of the SQL could not be restored —
    // not just a translation of the key.
    (
        "xml.parse.failed",
        "The mapper XML could not be parsed",
        "Mapper XML 解析失败，这个文件里的语句都无法还原",
    ),
    (
        "xml.mapper.root_invalid",
        "Root element is not <mapper>",
        "根元素不是 <mapper>，这个文件不能当作 Mapper 使用",
    ),
    (
        "xml.statement.not_found",
        "No statement with that id in the mapper",
        "Mapper 里没有该 id 的语句，没有可还原的 SQL",
    ),
    (
        "xml.statement.ambiguous",
        "Several mappers define that statement id; the namespace did not decide it",
        "多个 Mapper 都定义了该语句 id，又没指明 namespace，无法确定还原哪一个",
    ),
    (
        "xml.statement.duplicate",
        "Two statements share one id; the later one is kept",
        "同一个 id 出现两次，只保留后出现的语句",
    ),
    (
        "xml.file.unparseable",
        "The mapper file could not be read as XML; its statements are skipped",
        "Mapper 文件不是合法 XML，其中的语句被跳过、无法还原",
    ),
    (
        "xml.include.not_found",
        "The <include> fragment is not defined in this mapper set",
        "<include> 引用的片段在 Mapper 集合里找不到，这段 SQL 补不进来",
    ),
    (
        "xml.include.cycle",
        "The <include> fragments reference each other in a cycle",
        "<include> 片段循环引用，继续展开会无限递归，这段 SQL 只能截断",
    ),
    (
        "xml.include.too_deep",
        "The <include> fragments nest deeper than the renderer follows",
        "<include> 嵌套层数超过上限，更深的片段没有展开",
    ),
    (
        "ognl.unsupported",
        "The OGNL expression uses a construct the renderer does not support",
        "OGNL 表达式用了渲染器不支持的写法，判不出真假，依赖它的分支按不成立处理",
    ),
    (
        "ognl.eval_failed",
        "The OGNL expression could not be evaluated against the parameters",
        "OGNL 表达式按给定参数求值失败，依赖它的条件与占位符还原不出来",
    ),
    // Lane L-A (W1-1): expression nests deeper than the evaluator walks.
    (
        "ognl.too_deep",
        "This expression nests deeper than the preview evaluates (the limit is far above anything a mapper needs), so it was not evaluated. Simplify the expression.",
        "这个表达式的嵌套层数超过了预览能安全求值的深度（上限远高于正常 mapper 的写法），所以没有求值。请简化这个表达式。",
    ),
    // Lane L-A (W1-7 / C-56): the legacy ||expr|| wrapper.
    (
        "ognl.or_bar_wrap",
        "This expression is wrapped in || (as in ||expr||), which is not valid OGNL: the preview reads the inner expression, but MyBatis fails to parse it at runtime. Remove the surrounding ||.",
        "这个表达式被 || 包住（形如 ||expr||），不是合法的 OGNL：预览按里面的表达式解析了，但 MyBatis 运行时会解析失败。请去掉首尾的 ||。",
    ),
    // Lane L-A (W2-4 / C-54): no variant for the requested databaseId.
    (
        "xml.database_id.fallback",
        "This mapper has no statement variant for the dialect asked for; the default (no databaseId) statement was rendered instead, so the SQL below may not be what that database would run.",
        "这个 mapper 没有所求方言的语句变体，已改用不带 databaseId 的默认版渲染，下面的 SQL 未必是那个数据库会跑的那条。",
    ),
    (
        "xml.ew.missing_segment",
        "`${ew.…}` has no Wrapper segment: no Wrapper condition was supplied, so this part of the SQL is missing",
        "`${ew.…}` 没有对应的 Wrapper 片段（这次没有提供 Wrapper 查询条件），这段 SQL 还原不出来",
    ),
    (
        "xml.foreach.null_collection",
        "The <foreach> collection is null: the list was not supplied, so the loop produced no SQL",
        "<foreach> 的集合为 null（没有传入这个集合），循环一条 SQL 也生成不出来，该条件不完整",
    ),
    (
        "xml.foreach.not_iterable",
        "The <foreach> collection is not a list, array or map, so the loop cannot expand",
        "<foreach> 的集合不是列表、数组或 Map，循环无法展开，该条件不完整",
    ),
    (
        "xml.bind.failed",
        "A <bind> variable could not be evaluated and was bound as null. Tests and placeholders that use it see null, so the SQL below may lack a clause the running application would add.",
        "有一个 <bind> 变量求值失败，已按 null 绑定。后面引用它的 test 与占位符拿到的都是 null，下面的 SQL 可能比运行时少一个子句。",
    ),
    // The parser's own rejections (T-D306 §3): these come from
    // `core/xml/script.rs` as `BuildError.message_key`, so the preview pane and
    // the commands print them with the same `[key] sentence` shape.
    (
        "xml.choose.multiple_otherwise",
        "A <choose> has more than one <otherwise>; MyBatis uses the first and the rest never run",
        "<choose> 里有多个 <otherwise>，MyBatis 只用第一个，后面的永远不会生效",
    ),
    (
        "xml.script.root_invalid",
        "Annotation SQL is wrapped in <script> but its root element is something else, so nothing expands",
        "注解里的 SQL 用 <script> 包裹，但根元素不是 <script>，内容展开不出来",
    ),
    (
        "xml.unknown_element",
        "This element is not one MyBatis knows inside a statement, so the SQL it should add is missing",
        "这个标签不是 MyBatis 语句里认识的元素，它本该生成的那段 SQL 会缺失",
    ),
    (
        "ibatis.statement.required",
        "This sqlMap holds several statements; name the one to render",
        "该 sqlMap 含有多个语句，请指定要渲染的语句 id",
    ),
    (
        "ibatis.root_invalid",
        "Root element is not <sqlMap>",
        "根元素不是 <sqlMap>",
    ),
    (
        "ibatis.parse.failed",
        "The sqlMap document could not be parsed",
        "sqlMap 文档解析失败",
    ),
    (
        "ibatis.statement.not_found",
        "No statement with that id in the sqlMap",
        "sqlMap 中没有该 id 的语句",
    ),
    (
        "ibatis.statement.duplicate",
        "Two statements share one id; the later one is kept",
        "两个语句用了同一个 id，保留后出现的那个",
    ),
    (
        "ibatis.include.not_found",
        "The sql fragment referenced by <include> is not in the document",
        "<include> 引用的 sql 片段不在文档里",
    ),
    (
        "ibatis.include.cycle",
        "The sql fragments include each other in a cycle",
        "sql 片段之间循环引用",
    ),
    (
        "ibatis.include.too_deep",
        "The sql fragments nest deeper than the renderer follows",
        "sql 片段嵌套层数超过渲染器上限",
    ),
    (
        "ibatis.unknown_tag",
        "Unknown iBatis tag; its content is kept as text",
        "未知的 iBatis 标签，内容按文本保留",
    ),
    (
        "ibatis.iterate.not_collection",
        "<iterate> needs a collection property",
        "<iterate> 的 property 需要是集合",
    ),
    (
        "ibatis.condition.no_compare_target",
        "This condition tag has no property to compare",
        "该条件标签没有可比对的 property",
    ),
    (
        "ibatis.dollar.unclosed",
        "A # or $ placeholder is not closed",
        "# 或 $ 占位符没有闭合",
    ),
    (
        "ibatis.inline.malformed",
        "An inline parameter is malformed; it is kept verbatim",
        "内联参数格式有误，已按原文保留",
    ),
    (
        "ibatis.parameter_map.missing_id",
        "A <parameterMap> has no id",
        "<parameterMap> 缺少 id",
    ),
    (
        "ibatis.parameter_map.not_found",
        "The parameterMap named by the statement is not in the document",
        "语句引用的 parameterMap 不在文档里",
    ),
    (
        "ibatis.render.degraded",
        "The statement was rendered with a degradation",
        "语句渲染有降级项",
    ),
    (
        "wrapper.not_a_wrapper",
        "No wrapper class or method call found in the text",
        "文本里没有包装器类或链式方法调用",
    ),
    (
        "wrapper.table_unknown",
        "The entity table is unknown",
        "实体的表名未知",
    ),
    (
        "wrapper.update_fragment_only",
        "An update wrapper renders only its condition fragment",
        "update 包装器只渲染条件片段",
    ),
    (
        "wrapper.update_set_unparsed",
        "A SET call of the join update could not be resolved and is dropped",
        "联表更新的一个 SET 调用解析不了，已从 SET 清单剔除",
    ),
    (
        "wrapper.update_set_missing",
        "No SET call of the join update could be resolved, so no SQL is emitted",
        "联表更新的 SET 调用一个也解析不了，因此不输出 SQL",
    ),
    (
        "wrapper.unknown_field",
        "A field is not mapped to a column",
        "有字段没有映射到列",
    ),
    (
        "wrapper.column_unmapped_parent",
        "A field is not mapped to a column and a parent class of the entity could not be read",
        "有字段没有映射到列，且实体的父类源码读不到",
    ),
    (
        "wrapper.unsupported_method",
        "A wrapper method is not rendered",
        "有包装器方法未参与渲染",
    ),
    (
        "wrapper.structural_method",
        "The chain builds its joins or select list with a method this version does not render, so no SQL is emitted",
        "该链用本版不渲染的方法构造联表或查询列，因此不输出 SQL",
    ),
    (
        "wrapper.raw_fragment",
        "A raw SQL fragment from the chain is rendered verbatim",
        "链中的 SQL 片段按原文渲染",
    ),
    (
        "wrapper.join_table_unknown",
        "A joined entity's table is not in the projection",
        "联表实体的表名不在投影里",
    ),
    (
        "wrapper.between_arity",
        "between() needs exactly two values",
        "between() 需要两个值",
    ),
    (
        "wrapper.empty_in",
        "in()/notIn() got no values",
        "in()/notIn() 没有取值",
    ),
    (
        "wrapper.limit_not_literal",
        "limit() argument is not a literal",
        "limit() 的参数不是字面量",
    ),
    (
        "wrapper.last_not_literal",
        "last() argument is not a literal",
        "last() 的参数不是字面量",
    ),
    (
        "wrapper.param_value",
        "A value is a runtime variable; it renders as ?",
        "有取值是运行期变量，按 ? 渲染",
    ),
    (
        "wrapper.condition_runtime",
        "A condition prefix is a runtime expression; rendered as if it held",
        "条件首参是运行时表达式，已按「成立」渲染",
    ),
    (
        "wrapper.if_exists.runtime_value",
        "An *IfExists condition's value is a runtime expression, so the condition renders as if the value existed",
        "*IfExists 条件的取值是运行时表达式，已按「取值存在」渲染该条件",
    ),
    (
        "wrapper.receiver_mismatch",
        "The chain is called on a different wrapper than the one detected",
        "链路调用的接收者与识别到的包装器不一致",
    ),
    (
        "wrapper.entity.not_found",
        "The entity class is not in the project; no column mapping",
        "项目里找不到该实体类，没有字段到列的映射",
    ),
    (
        "wrapper.entity.ambiguous",
        "Several classes share that name and nothing says which one is meant; use the fully-qualified name",
        "有多个同名类，无法判断指哪一个；请用全限定名",
    ),
    (
        "wrapper.column.derived",
        "The table name or some column names follow MyBatis-Plus defaults; fields without @TableField use default naming",
        "表名或部分列名按 MyBatis-Plus 默认规则推导，未标注 @TableField 的字段按默认命名",
    ),
    (
        "wrapper.render.note",
        "Wrapper render note",
        "包装器渲染说明",
    ),
    (
        "wrapper.empty_fragment",
        "Nothing to render: the wrapper has no condition",
        "没有可渲染的内容：包装器没有条件",
    ),
    (
        "wrapper.fragment_input",
        "This is Java wrapper code, not SQL: open the chain in the editor and use Preview SQL, or click the gutter icon beside it",
        "这是 Java Wrapper 代码，不是 SQL：请在编辑器里对该链用「预览 SQL」，或点击行号栏旁的 gutter 图标",
    ),
    (
        "wrapper.too_deep",
        "The chain nests lambda bodies or sub-selects deeper than this version reads; no SQL is emitted",
        "该链嵌套的 lambda 体或子查询层数超过本版能读的上限，因此不输出 SQL",
    ),
    // W6: the wrapper boolean-prefix probe (the reference's `WrapperFlagOutcome`).
    // The three labels are the reference's texts verbatim: `default_true` says
    // "true by default" on purpose, because a runtime placeholder is not an
    // evaluated `true` — the render merely assumes it holds.
    ("view.workbench.flag.always_true", "always true", "恒真"),
    ("view.workbench.flag.always_false", "always false", "恒假"),
    (
        "view.workbench.flag.default_true",
        "true by default",
        "恒真·缺省",
    ),
    (
        "view.workbench.flag.tooltip",
        "Boolean flag: {0} → {1}",
        "布尔标志：{0} → {1}",
    ),
    // C06: named parameters with their type class (lane W2-2).
    (
        "view.workbench.conditions.title",
        "Dynamic conditions",
        "动态条件",
    ),
    (
        "view.workbench.conditions.hint",
        "Untick a condition to leave that branch out of the render.",
        "取消勾选后，该分支不参与本次渲染。",
    ),
    ("view.workbench.conditions.all", "All", "全选"),
    ("view.workbench.conditions.none", "None", "全不选"),
    (
        "view.workbench.param.empty.number",
        "number, e.g. 1",
        "数字，例如 1",
    ),
    (
        "view.workbench.param.empty.temporal",
        "date, e.g. 2026-11-27",
        "日期，例如 2026-11-27",
    ),
    (
        "view.workbench.param.empty.collection",
        "list, e.g. 1,2,3",
        "集合，例如 1,2,3",
    ),
    (
        "view.workbench.param.empty.object",
        "object property",
        "对象属性",
    ),
    (
        "view.workbench.param.warn.number",
        "This value is not a number",
        "该值不是数字",
    ),
    (
        "view.workbench.param.warn.temporal",
        "This value is not a date",
        "该值不是日期",
    ),
    // C14: the interceptor simulation notes, shown in the render's reasons.
    (
        "preview.intercept.logicDelete",
        "Simulated logic delete: {0}",
        "已模拟逻辑删除：{0}",
    ),
    (
        "preview.intercept.tenant",
        "Simulated tenant line: {0}",
        "已模拟多租户：{0}",
    ),
    (
        "preview.intercept.pagination",
        "Simulated pagination: {0}",
        "已模拟分页：{0}",
    ),
    (
        "preview.intercept.tablePrefix",
        "Simulated table prefix: {0}",
        "已模拟表名前缀：{0}",
    ),
    (
        "preview.intercept.tableSuffix",
        "Simulated table suffix: {0}",
        "已模拟表名后缀：{0}",
    ),
    (
        "preview.intercept.removeTablePrefix",
        "Removed table name prefix: {0}",
        "已移除表名前缀：{0}",
    ),
    (
        "preview.intercept.removeTableSuffix",
        "Removed table name suffix: {0}",
        "已移除表名后缀：{0}",
    ),
    (
        "preview.intercept.skipExisting",
        "Not injected, the statement already mentions {0}",
        "未注入：语句里已经有 {0}",
    ),
    (
        "preview.intercept.tableNotPrefixed",
        "Table left unprefixed: {0}",
        "未加表前缀：{0}",
    ),
    (
        "preview.intercept.paginationOrderBy",
        "SQL Server OFFSET/FETCH needs an ORDER BY",
        "SQL Server 的 OFFSET/FETCH 需要 ORDER BY",
    ),
    // Describe Table (API 1.20): the only outcome that is a message rather than
    // rendered text — the permission was refused or the source is not connected,
    // so there is nothing to read. The command still succeeds partially when
    // other tables in the same selection could be read.
    (
        "db.schema.unavailable",
        "The table's structure could not be read: tick `database.schema` in Settings › Plugins › Installed › Permissions (scroll down — it sits near the end of the list), and keep the data source connected in the Database tool window",
        "读不到这张表的结构：在 设置 › 插件 › 已安装 › Permissions 里勾选 `database.schema`（往下翻，它在列表靠后），并确认 Database 工具窗里的数据源已连接",
    ),
    // Open in Query Console / View Table Data (API 1.21). Both are the same kind
    // of answer as `db.schema.unavailable`: nothing was opened, so the message
    // is the advice. The console one names its own grant; the grid one names the
    // high-risk `database.query`, which is a different tick-box.
    (
        "db.schema.console-unavailable",
        "The Query Console could not be opened: tick `database.schema` in Settings › Plugins › Installed › Permissions (scroll down — it sits near the end of the list), and keep the data source connected in the Database tool window",
        "打不开查询控制台：在 设置 › 插件 › 已安装 › Permissions 里勾选 `database.schema`（往下翻，它在列表靠后），并确认 Database 工具窗里的数据源已连接",
    ),
    (
        "db.schema.data-unavailable",
        "The table data could not be opened: tick `database.query` in Settings › Plugins › Installed › Permissions (it is a high-risk grant, near the end of the list), and keep the data source connected in the Database tool window",
        "打不开表数据：在 设置 › 插件 › 已安装 › Permissions 里勾选 `database.query`（这是高风险权限，在列表靠后），并确认 Database 工具窗里的数据源已连接",
    ),
    // SQL → Java: the generator's own message keys. Without these the panel
    // printed the raw key (`gen.java.entity_required`) — seen in the live IDE
    // when the entity field was left empty.
    (
        "gen.java.entity_required",
        "Enter the entity class name (for example User).",
        "请填写实体类名（例如 User）。",
    ),
    (
        "gen.java.table_required",
        "The statement names no table, so the entity class cannot be inferred.",
        "语句里没有表名，无法推断实体类。",
    ),
    (
        "gen.java.not_select",
        "Only SELECT statements can be turned into a Java wrapper.",
        "只有 SELECT 语句能转成 Java 包装器。",
    ),
    (
        "gen.java.union_unsupported",
        "UNION has no wrapper equivalent.",
        "UNION 没有包装器等价写法。",
    ),
    (
        "gen.java.join_unsupported",
        "JOIN is not supported by this generator.",
        "本生成器不支持 JOIN。",
    ),
    (
        "gen.java.group_unsupported",
        "GROUP BY is not supported.",
        "不支持 GROUP BY。",
    ),
    (
        "gen.java.having_unsupported",
        "HAVING is not supported.",
        "不支持 HAVING。",
    ),
    (
        "gen.java.subquery_unsupported",
        "Subqueries are not supported.",
        "不支持子查询。",
    ),
    (
        "gen.java.in_subquery_unsupported",
        "IN (subquery) is not supported.",
        "不支持 IN（子查询）。",
    ),
    (
        "gen.java.distinct_unsupported",
        "DISTINCT is not supported.",
        "不支持 DISTINCT。",
    ),
    (
        "gen.java.limit_unsupported",
        "LIMIT/OFFSET belongs to the caller's page object, not the wrapper.",
        "LIMIT/OFFSET 由调用方的分页对象表达，包装器里不生成。",
    ),
    (
        "gen.java.offset_param_unsupported",
        "OFFSET with a bound parameter is not supported.",
        "不支持带绑定参数的 OFFSET。",
    ),
    (
        "gen.java.unsupported_order_by",
        "This ORDER BY form is not supported.",
        "不支持这种 ORDER BY 写法。",
    ),
    (
        "gen.java.unsupported_projection",
        "This SELECT list cannot be mapped to columns.",
        "这组查询列无法映射到列。",
    ),
    (
        "gen.java.unsupported_condition",
        "This WHERE condition is not supported.",
        "不支持这个 WHERE 条件。",
    ),
    (
        "gen.java.unsupported_in",
        "This IN form is not supported.",
        "不支持这种 IN 写法。",
    ),
    (
        "gen.java.unsupported_like",
        "This LIKE form is not supported.",
        "不支持这种 LIKE 写法。",
    ),
    (
        "gen.java.unsupported_between",
        "BETWEEN is not supported.",
        "不支持 BETWEEN。",
    ),
    (
        "gen.java.unsupported_value",
        "This value cannot become a wrapper argument.",
        "这个值无法转换成包装器参数。",
    ),
    (
        "gen.java.missing_value",
        "A comparison is missing its value.",
        "比较条件缺少值。",
    ),
    (
        "gen.java.empty_in_list",
        "The IN list is empty.",
        "IN 列表为空。",
    ),
    (
        "gen.java.unbalanced_parentheses",
        "The parentheses do not balance.",
        "括号不配对。",
    ),
    (
        "gen.java.unknown_table_alias",
        "The statement uses a table alias it never defines.",
        "语句用了未定义的表别名。",
    ),
    (
        "gen.java.null_comparison",
        "Comparing with NULL; use IS NULL instead.",
        "与 NULL 做比较，应改用 IS NULL。",
    ),
    (
        "gen.java.column_to_column",
        "Column-to-column comparison is not supported.",
        "不支持列与列比较。",
    ),
    (
        "gen.java.like_wildcard_unsupported",
        "This wildcard form is not supported.",
        "不支持这种通配符写法。",
    ),
    (
        "gen.java.like_without_wildcard",
        "The LIKE value carries no `%`; a plain equality is usually meant.",
        "LIKE 的值不含 `%`，通常应改用等值比较。",
    ),
    (
        "gen.java.like_middle_wildcard",
        "A leading or middle `%` cannot use the index.",
        "前导或中间的 `%` 用不上索引。",
    ),
    (
        "gen.java.like_param_unsupported",
        "LIKE with a bound parameter is not supported.",
        "不支持带绑定参数的 LIKE。",
    ),
    (
        "gen.java.ambiguous_quoted_value",
        "The quoted value is ambiguous.",
        "带引号的值有歧义。",
    ),
    (
        "gen.crud.batch_rows_zero",
        "A batch INSERT needs at least one row.",
        "批量 INSERT 至少要一行。",
    ),
    // Generator and rollback rejections (T-D306 追加). A `GenError` reaches the
    // Output as `-- error [key]: detail` and the MCP `generate_crud` /
    // `rollback_plan` envelope as `error.message_key`, so every rejection needs
    // a sentence saying what is missing and what to change.
    (
        "gen.error.empty_sql",
        "There is no SQL to work with: the input is empty.",
        "没有可用的 SQL：输入是空的，请先给出要处理的语句。",
    ),
    (
        "gen.error.no_columns",
        "The table has no columns (or none writable), so nothing can be generated.",
        "表没有列（或没有可写的列），生成不出内容。请在表描述里补上列定义。",
    ),
    (
        "gen.error.no_primary_key",
        "No primary key: a row cannot be located, so no CRUD or rollback SQL can be generated.",
        "没有主键，定位不到具体某一行，CRUD 与回滚 SQL 都生成不出来。请在表描述里标出主键。",
    ),
    (
        "gen.error.unknown_dialect",
        "That dialect is not supported, so quoting and pagination would be a guess.",
        "不支持这个方言，引号与分页的写法只能靠猜。请在设置里选一个受支持的方言。",
    ),
    (
        "gen.error.empty_column_name",
        "A column has an empty name, but every column needs one.",
        "有一列的列名是空的。每列都必须有名字，请补上后再生成。",
    ),
    // Rollback plan refusals: a plan reverses exactly one UPDATE / DELETE that
    // locates its rows by the primary key, and any missing piece stops it.
    (
        "gen.rollback.multi_statement",
        "The SQL holds more than one statement; a rollback plan reverses exactly one UPDATE or DELETE.",
        "这段 SQL 里有多个语句。一份回滚计划只对应一条 UPDATE 或 DELETE，请拆开后逐条生成。",
    ),
    (
        "gen.rollback.not_dml",
        "Only UPDATE and DELETE can be reversed; this statement has no change to undo.",
        "只有 UPDATE 和 DELETE 能生成回滚计划，这条语句没有可撤销的数据改动。",
    ),
    (
        "gen.rollback.table_required",
        "The statement names no target table, so there is nothing to restore.",
        "语句里找不到目标表，回滚不知道要恢复哪些行。请确认语句里的表名。",
    ),
    (
        "gen.rollback.table_mismatch",
        "The statement touches a different table than the table description given.",
        "语句操作的表和给出的表描述不是同一张，请确认两边的表名一致。",
    ),
    (
        "gen.rollback.where_required",
        "No WHERE clause: a rollback would have to restore the whole table, so the plan is refused.",
        "没有 WHERE 条件。这样的回滚要恢复整张表，风险太大，所以拒绝生成。请先补上定位条件。",
    ),
    (
        "gen.rollback.where_without_primary_key",
        "The WHERE clause does not constrain every primary key column with equality, so rows cannot be located reliably.",
        "WHERE 没有用等值条件覆盖全部主键列，定位不到确定的行。请把主键列都写成「列 = 值」。",
    ),
    (
        "gen.rollback.no_set_columns",
        "The UPDATE's SET clause has no column that can be parsed, so there is nothing to restore.",
        "UPDATE 的 SET 子句里解析不出任何列，回滚没有可恢复的字段。请检查 SET 子句的写法。",
    ),
    (
        "gen.rollback.primary_key_update",
        "The UPDATE changes a primary key column; the before-image is keyed by it, so the plan is refused.",
        "UPDATE 改的是主键列。回滚要靠主键定位原行，主键一变就对不上，所以拒绝生成。",
    ),
    // A note, not a refusal: the plan's reverse statements take `?` placeholders
    // from the row's old values, which the caller has to read first.
    (
        "gen.rollback.before_image_required",
        "Run the snapshot query before the forward statement: the reverse SQL's ? placeholders are filled from the listed columns in order.",
        "执行原语句之前，先跑给出的快照查询：回滚 SQL 里的 ? 按列出的列顺序，填入这些列的旧值。",
    ),
    // C-22: the three extended CRUD families. A convention column (`deleted`,
    // `version`) is only used when the table has one, so these two fire only
    // when the caller names a column the table does not have.
    (
        "gen.crud.logic_column_missing",
        "The table has no such logic-delete column, so the soft-delete statements cannot be generated.",
        "表里没有指定的逻辑删除列，生成不出软删除语句。请核对该列名，或改用自动识别。",
    ),
    (
        "gen.crud.version_column_missing",
        "The table has no such version column, so the optimistic-lock UPDATE cannot be generated.",
        "表里没有指定的版本列，生成不出乐观锁 UPDATE。请核对该列名，或改用自动识别。",
    ),
    // C-24: INSERT → DELETE. The reverse needs the inserted values themselves,
    // so every rejection says which part of the INSERT it could not read.
    (
        "gen.rollback.insert_revert",
        "The reverse of this INSERT is a DELETE located by the values it wrote.",
        "这条 INSERT 的反向操作是用它写入的值定位行再 DELETE。执行前先确认影响到行数。",
    ),
    (
        "gen.rollback.full_row_predicate",
        "The reverse DELETE matches every column, so an identical duplicate row would be deleted too.",
        "反向 DELETE 用整行值定位，值完全相同的另一行也会被一起删掉。执行前先确认行数。",
    ),
    (
        "gen.rollback.insert_columns_required",
        "The INSERT lists no columns, so the value order is unknown and the reverse cannot be built.",
        "这条 INSERT 没写列名，列顺序只能靠表结构猜，生成不出回滚。请把列名补进 INSERT。",
    ),
    (
        "gen.rollback.insert_values_required",
        "The INSERT's values are not in the text (INSERT … SELECT), so the reverse cannot be built.",
        "这条 INSERT 的值不在语句里（例如 INSERT … SELECT），回滚定位不到具体值。请改用带 VALUES 的 INSERT。",
    ),
    (
        "gen.rollback.insert_column_unknown",
        "The INSERT names a column the table description does not have.",
        "INSERT 里的列在表描述里找不到，两边对不上。请确认表描述与语句用的是同一张表。",
    ),
    (
        "gen.rollback.insert_value_count",
        "A value row has a different number of values than the column list.",
        "有一行的值与列数不一致，语句本身就有问题。先修正 INSERT 再生成回滚。",
    ),
    (
        "gen.rollback.insert_value_expression",
        "A value is an expression or a function call, so it cannot be turned into a locating predicate.",
        "某个值是表达式或函数调用，无法据此拼出定位条件。请把该列改成字面量或 ? 参数。",
    ),
    (
        "gen.rollback.insert_upsert_unsupported",
        "The INSERT is an upsert (ON DUPLICATE KEY / ON CONFLICT), so it may also update existing rows.",
        "这是 upsert（ON DUPLICATE KEY / ON CONFLICT），可能同时改动已存在的行，一份 DELETE 回滚不安全。请把 INSERT 与 UPDATE 分开生成。",
    ),
    (
        "gen.rollback.insert_trailing_clause",
        "The INSERT has a trailing clause this generator does not read, so the reverse would be a guess.",
        "INSERT 后面还有本生成器读不懂的子句，回滚只能靠猜，所以不予生成。请去掉该子句后重试。",
    ),
    // Performance rule advice (T-D306 §3). A finding reaches the preview pane
    // and the MCP payload as `[rule_id] message_key detail`, so the text has to
    // read as advice the user can act on — `the index is not used, do this` —
    // not as a translation of the rule's name. `perf.index.*` is the reason of
    // an index suggestion and is always `partial`: derived from the SQL text
    // alone, without statistics.
    (
        "perf.missing_where",
        "UPDATE or DELETE has no WHERE clause: it touches every row in the table.",
        "UPDATE / DELETE 没有 WHERE 条件，会改动全表的数据。确认这是有意的整表操作，否则先补上过滤条件。",
    ),
    // C-25: a WHERE clause that exists but does not select rows. Every one of
    // these is an `error`, like `perf.missing_where` — each text below says
    // which part of the predicate is vacuous and what to replace it with.
    (
        "perf.unbounded_always_true",
        "The WHERE clause is a constant that is always true, so it selects every row.",
        "WHERE 的条件恒为真，等于没有过滤，会命中全表。检查动态条件是不是全被跳过了；确实要整表操作就明说。",
    ),
    (
        "perf.unbounded_or_true",
        "One OR branch is always true, so the other branches no longer filter anything.",
        "OR 里有一支恒为真，其余条件等于失效，会命中全表。把这一支去掉，或改用 AND 拼接条件。",
    ),
    (
        "perf.unbounded_self_compare",
        "A column is compared with itself, which holds for every non-NULL row.",
        "拿一列和它自己比较，非 NULL 的行全部命中，等于没有过滤。请确认这一侧本应是比较某个值。",
    ),
    (
        "perf.unbounded_like_wildcard",
        "The only condition is a wildcard LIKE that matches every non-NULL value.",
        "唯一的条件是通配符 LIKE（%），非 NULL 的值全部命中，等于没有过滤。请补上真正要匹配的内容。",
    ),
    (
        "perf.unbounded_subquery_only",
        "The predicate is a subquery that never references the written row, so its result is the same for every row.",
        "过滤条件是一个不看当前行的子查询，对每一行的结果都一样，等于没有过滤。请改成与当前表关联的子查询或 JOIN。",
    ),
    (
        "perf.unbounded_no_column",
        "The WHERE clause names none of the table's columns, so nothing ties the write to specific rows.",
        "WHERE 里没有任何一列参与，语句和具体哪些行没有关系，等于没有过滤。请补上按列过滤的条件。",
    ),
    (
        "perf.unbounded_parse_failure",
        "The statement has an unclosed bracket or quote, so its effect cannot be established — assuming the worst.",
        "语句里有没闭合的括号或引号，看不出它到底会改哪些行，因此按最坏情况提示：当作无界写处理。先修好语法再跑。",
    ),
    (
        "perf.leading_wildcard",
        "LIKE starts with a wildcard, so no index can serve the search.",
        "LIKE 以 % 开头，索引用不上，只能全表扫。能改成前缀匹配（abc%）就改，否则考虑全文检索或前缀索引。",
    ),
    (
        "perf.function_on_column",
        "A function wraps a column in WHERE, so the index on that column is bypassed.",
        "WHERE 里对列套了函数，这一列上的索引用不上。把函数挪到值的一侧，例如用范围条件代替 DATE(col) = …。",
    ),
    (
        "perf.implicit_type_conversion",
        "A column is compared with a value of another type, so the column's index is bypassed.",
        "列和不同类型的值比较，数据库要做隐式类型转换，这一列的索引用不上。把值换成列的类型，例如数字列别传字符串。",
    ),
    (
        "perf.implicit_type_conversion.heuristic",
        "Guessed from the column name, not from the schema: confirm the column type before acting.",
        "这是按列名推断的，没有读到表结构。先对照实际列类型，再决定要不要改。",
    ),
    (
        "perf.dialect_quote_mismatch",
        "The identifier quotes do not match the dialect, so these names are read as something else.",
        "标识符的引号和当前方言不匹配，数据库会把它们当成别的东西。改成该方言支持的引号风格，或换用对方言的标识符。",
    ),
    (
        "perf.dialect_quote_mismatch_ansi_quotes",
        "The quotes are ambiguous in this dialect: ANSI double quotes may be read as string literals.",
        "这个方言里双引号有歧义，既可能当标识符也可能当字符串。写明方言，或改用该方言自己的标识符引号。",
    ),
    (
        "perf.select_star",
        "SELECT * reads every column; list the columns the caller actually needs.",
        "SELECT * 会把所有列都取回来。写出真正要用的列，少读数据，也不怕表结构改动。",
    ),
    (
        "perf.select_star_with_join",
        "SELECT * across a join brings columns from every joined table.",
        "多表 JOIN 还用了 SELECT *，各表的列会全部带回来。写明需要的列，尤其是同名列要加别名。",
    ),
    (
        "perf.order_by_without_limit",
        "ORDER BY without a row limit sorts every matched row.",
        "排序没有配行数限制，会把所有命中的行都排一遍。加上 LIMIT，或者说明这里确实要全量排序。",
    ),
    (
        "perf.order_by_rand",
        "ORDER BY RAND()/RANDOM() builds a random value per row and cannot use an index.",
        "ORDER BY RAND() 会给每一行生成随机值再排序，用不上索引，数据量大时很慢。改成按主键取随机区间。",
    ),
    (
        "perf.offset_pagination",
        "A large OFFSET makes the database walk every skipped row.",
        "分页的 OFFSET 很大时，数据库要把跳过的行逐个数过去。改成基于上一页最后一行的键集分页（WHERE id > 上一页末值）。",
    ),
    (
        "perf.union_instead_of_union_all",
        "UNION de-duplicates the whole result; UNION ALL skips that when duplicates are acceptable.",
        "UNION 会额外做一次全局去重。两边不可能重复时改用 UNION ALL，能省掉排序去重的开销。",
    ),
    (
        "perf.group_by_without_aggregate",
        "GROUP BY has no aggregate function, so the grouping only de-duplicates rows.",
        "GROUP BY 里没有聚合函数，分组只起到去重作用。如果本意就是去重，用 DISTINCT 更直接。",
    ),
    (
        "perf.aggregate_without_group",
        "An aggregate is used without GROUP BY, so the whole table counts as one group.",
        "用了聚合函数却没有 GROUP BY，全表算作一组，只会返回一行。如果本意是分组统计，补上 GROUP BY。",
    ),
    (
        "perf.having_without_group",
        "HAVING without GROUP BY filters one implicit group; the condition belongs in WHERE.",
        "没有 GROUP BY 却用了 HAVING，它过滤的是全表这一组。条件能放进 WHERE 就放进去，能先用索引过滤。",
    ),
    (
        "perf.multiple_group_by_orders",
        "GROUP BY and ORDER BY list many columns; every extra column adds a sort key.",
        "GROUP BY 和 ORDER BY 的列很多，排序键越多越慢。确认这些列都必要，能去掉的先去掉。",
    ),
    (
        "perf.distinct_with_join",
        "DISTINCT over a join de-duplicates the whole result; the join is probably repeating rows.",
        "JOIN 之后用了 DISTINCT，通常说明关联出了一对多的重复行。先确认关联条件能不能唯一确定一行。",
    ),
    (
        "perf.join_without_on",
        "A JOIN has no ON condition, which pairs every row with every row.",
        "JOIN 没有 ON 条件，等于把两张表做笛卡尔积。补上关联条件；确实要全组合就写 CROSS JOIN 表明意图。",
    ),
    (
        "perf.correlated_subquery",
        "The subquery references the outer table, so it runs once per outer row.",
        "子查询引用了外层表的列，外层每扫一行它就执行一次。改成 JOIN 或先算中间结果，通常快得多。",
    ),
    (
        "perf.subquery_depth",
        "Subqueries nest more than two levels deep; both the plan and the reading get worse.",
        "子查询嵌套超过两层，执行计划和可读性都会变差。尽量拆成 JOIN 或分步的中间结果。",
    ),
    (
        "perf.nested_subquery_in_select",
        "A subquery in the select list runs for every returned row.",
        "SELECT 列表里的子查询会按返回行数逐行执行。能改成 JOIN 或一次聚合就先改。",
    ),
    (
        "perf.no_limit_large_result",
        "A multi-table query with no WHERE and no row limit can return a very large result.",
        "多表关联既没有 WHERE 也没有行数限制，可能一次返回大量数据。补上过滤条件或 LIMIT 再跑。",
    ),
    (
        "perf.in_clause_overflow",
        "The IN list is long; matching it row by row is slow and can hit the SQL length limit.",
        "IN 列表很长，逐值匹配开销大，还可能撞上 SQL 长度上限。考虑改成临时表关联或分批查询。",
    ),
    (
        "perf.param_limit_exceeded",
        "The IN list is longer than this database accepts: the statement will fail at run time.",
        "这个 IN 列表超过了该数据库允许的参数个数上限，真机上这条语句会直接报错，而不是变慢。改成分批查询或临时表关联。",
    ),
    (
        "dialect.oracle_limit_rownum_unprobed",
        "Oracle pagination shape depends on the Hibernate major version: 5.x always wraps the query in a ROWNUM subquery and only 6.x on 12c+ uses OFFSET…FETCH, which 11g and older do not support. This preview shows the 12c+ FETCH shape because nothing said which one runs.",
        "Oracle 分页形态取决于 Hibernate 大版本：5.x 一律包成 ROWNUM 子查询，6.x + 12c 才用 OFFSET…FETCH，11g 及以前不支持 FETCH 语法。本次没有探测到版本，预览按 12c+ 的 FETCH 形态渲染。",
    ),
    (
        "perf.param_limit_exceeded_unverified",
        "The IN list is over the limit this database is believed to accept (the number is unverified).",
        "这个 IN 列表超过了该数据库推测的参数个数上限（这个数字没有真机验证过）。先按超限处理，分批查询最稳。",
    ),
    (
        "perf.or_condition_count",
        "The WHERE clause has more than three OR conditions, which easily defeats index range scans.",
        "WHERE 里的 OR 超过三个，索引范围扫描容易失效。能合并的条件合并，或拆成几个查询用 UNION ALL。",
    ),
    (
        "perf.not_in",
        "NOT IN returns no row at all when the list contains NULL; NOT EXISTS is safe.",
        "NOT IN 只要列表里出现 NULL 就一行都不返回。改用 NOT EXISTS，或者先把这个列表里的 NULL 去掉。",
    ),
    (
        "perf.null_comparison",
        "Comparing a column with = NULL or <> NULL never matches; NULL needs IS NULL.",
        "用 = NULL 或 <> NULL 比较永远不成立。改成 IS NULL / IS NOT NULL。",
    ),
    (
        "perf.between_on_dates",
        "BETWEEN on a DATETIME column drops the tail of the end day; a DATE column is fine.",
        "DATETIME 列用 BETWEEN 会漏掉结束那天的后半段。改成 >= 当天零点 AND < 次日零点；列本身是 DATE 就没这个问题。",
    ),
    (
        "perf.temporary_table",
        "The query reads or creates a temporary table; temporary tables usually have no index.",
        "查询里用了临时表，临时表一般没有索引，执行计划也会退步。确认能不能换成子查询或普通表。",
    ),
    (
        "perf.index.suggest_single",
        "A single-column index on this column would serve the equality filter.",
        "这一列常做等值过滤，可以给它建单列索引。",
    ),
    (
        "perf.index.suggest_composite",
        "A composite index on these columns, equality columns first, matches this filter.",
        "这几列一起过滤，按「等值列在前、范围列在后」建复合索引更合适。",
    ),
    (
        "perf.index.suggest_order_by",
        "An index on the ORDER BY columns would let the database skip the sort.",
        "给这几个排序列建索引，数据库就不必再单独排序。",
    ),
    // Engine, EXPLAIN and MCP keys (T-D306 追加). The engine side returns
    // `messageKey`; this plugin owns key → text, so a missing entry is a raw key
    // in an MCP payload or in the degrade line the UI shows.
    (
        "engine.crashed",
        "The engine process exited unexpectedly; the plugin fell back to plain-text mode.",
        "引擎进程意外退出，插件退回了纯文本模式。可以重启后再试。",
    ),
    (
        "engine.download.disabled",
        "The engine jar is missing and automatic download is off, so only plain-text mode is available.",
        "引擎 jar 不在，自动下载又是关闭的，只能退回纯文本模式。可以打开自动下载，或手工放入引擎 jar。",
    ),
    (
        "engine.download.failed",
        "Downloading the engine jar failed; the plugin fell back to plain-text mode.",
        "引擎 jar 下载失败，插件退回了纯文本模式。检查网络或代理后重试。",
    ),
    (
        "engine.sha256.malformed",
        "The pinned engine checksum is not a valid SHA-256, so no jar is trusted.",
        "引擎校验值的记录格式不对（引擎版本文件损坏），因此不再信任任何 jar。请恢复配套的版本文件。",
    ),
    (
        "engine.sha256.mismatch",
        "The engine jar does not match its pinned checksum, so it is not started.",
        "引擎 jar 与记录的校验值不符，不予启动。请重新获取插件配套的那一版引擎。",
    ),
    (
        "engine.spawn.failed",
        "The engine process could not be started; only plain-text mode is available.",
        "引擎进程起不来，只能退回纯文本模式。检查本机 Java 是否可用。",
    ),
    // API 1.26 `process.program-state("java")`: the three non-ready states each
    // have a different fix, so the engine's degrade key names the grant state
    // instead of sending everyone to "is Java installed?".
    (
        "engine.program.notGranted",
        "The `process:java` permission is not granted, so the engine cannot start; only plain-text mode is available. Grant it in Settings › Plugins › Installed › Permissions and try again.",
        "未授予 process:java 权限，引擎起不来，只能退回纯文本模式。请在 设置 › 插件 › 已安装 › Permissions 授予该权限后重试。",
    ),
    (
        "engine.program.notApproved",
        "The `process:java` permission is granted, but no Java executable is approved yet. Run \"Approve Java for engine\" to confirm the `java` on PATH.",
        "已授予 process:java 权限，但还没有批准任何 Java 可执行文件。请运行「批准 Java 作为引擎程序」命令，确认 PATH 上的 java。",
    ),
    (
        "engine.program.changed",
        "The approved Java executable changed or disappeared, so the engine cannot start; only plain-text mode is available. Review it in Settings › Plugins › Installed › Permissions.",
        "已批准的 Java 可执行文件已变更或消失，引擎起不来，只能退回纯文本模式。请到 设置 › 插件 › 已安装 › Permissions 重新核对可执行文件。",
    ),
    (
        "engine.java.unsupportedVersion",
        "The `java` this machine runs is older than the engine jar's bytecode, so the engine cannot start and only plain-text mode is available. Install JDK 17 or newer, then point MPSV_ENGINE_JAVA (or JAVA_HOME) at it, or put that JDK first on PATH.",
        "本机运行的 java 比引擎 jar 的字节码版本旧，引擎起不来，只能退回纯文本模式。装一个 JDK 17 或更高版本，再用 MPSV_ENGINE_JAVA（或 JAVA_HOME）指过去，或把它放到 PATH 最前面。",
    ),
    (
        "engine.handshake.failed",
        "The engine process started but did not answer the version handshake in time.",
        "引擎进程起来了，但没在时限内回应版本握手。重试一次；仍然失败就换回配套的引擎版本。",
    ),
    (
        "engine.version.mismatch",
        "The engine reports a different version than this plugin expects.",
        "引擎报告的版本与本插件要求的版本不一致。请换成插件配套的引擎版本。",
    ),
    (
        "engine.explain.unavailable",
        "No EXPLAIN result was supplied and the plugin cannot run SQL itself, so no plan can be produced.",
        "没有传入 EXPLAIN 结果，而插件本身不执行 SQL，所以拿不到执行计划。请把数据库返回的计划内容一起传进来。",
    ),
    (
        "explain.error.timeout",
        "The database timed out while planning the statement.",
        "数据库在执行计划阶段超时了。可以缩小查询范围，或调大超时后重试。",
    ),
    (
        "explain.error.permission",
        "The connection is not allowed to EXPLAIN this statement.",
        "这个连接没有 EXPLAIN 这条语句的权限。换一个有权限的账号再试。",
    ),
    (
        "explain.error.syntax",
        "The database rejected the statement's syntax, so there is nothing to plan.",
        "数据库报了语法错误，没有可生成的执行计划。先修好 SQL 再试。",
    ),
    (
        "explain.error.connection",
        "The database connection failed, so the plan could not be produced.",
        "连不上数据库，执行计划拿不到。检查连接配置与网络。",
    ),
    (
        "explain.error.other",
        "The database returned an error this plugin does not classify.",
        "数据库返回了插件未分类的错误，详情见后面的原始信息。",
    ),
    (
        "explain.reject.writeStatement",
        "EXPLAIN runs SELECT / WITH / VALUES / TABLE only; a write is refused before it reaches the database.",
        "EXPLAIN 只接受 SELECT / WITH / VALUES / TABLE，写语句还没到数据库就被拦住。",
    ),
    (
        "explain.reject.multiStatement",
        "EXPLAIN runs one statement; split the text before asking for a plan.",
        "EXPLAIN 一次只跑一条语句，请先拆开再生成计划。",
    ),
    (
        "explain.reject.dialect",
        "This dialect has no EXPLAIN support in this build, so no plan can be produced.",
        "这个方言在当前版本不支持 EXPLAIN，生成不了执行计划。",
    ),
    // Lane L-D (§3.1): the four read-shape refusals of the read-only gate.
    (
        "explain.reject.lockingRead",
        "EXPLAIN runs plain reads only; FOR UPDATE / FOR SHARE take locks and are refused before they reach the database.",
        "EXPLAIN 只接受普通读；FOR UPDATE / FOR SHARE 会加锁，还没到数据库就被拦住。",
    ),
    (
        "explain.reject.selectInto",
        "EXPLAIN runs plain reads only; SELECT … INTO writes a file, a variable or a table and is refused before it reaches the database.",
        "EXPLAIN 只接受普通读；SELECT … INTO 会写文件、写变量或建表，还没到数据库就被拦住。",
    ),
    (
        "explain.reject.executableComment",
        "The statement contains a MySQL executable comment (/*! … */ or /*M! … */); the server runs its contents, so it is refused rather than explained.",
        "语句里有 MySQL 可执行注释（/*! … */ 或 /*M! … */）；服务端会把注释内容当 SQL 执行，所以直接拒绝，不做 EXPLAIN。",
    ),
    (
        "explain.reject.hiddenExplain",
        "An EXPLAIN prefix sits behind a leading comment and cannot be stripped; send the bare query instead.",
        "EXPLAIN 前缀被前导注释挡住、剥不掉；请直接发不带 EXPLAIN 的查询。",
    ),
    (
        "mcp.error.invalid_arguments",
        "The tool call's arguments are invalid; the detail names the field that failed.",
        "工具调用的参数不合法，具体是哪一项见后面的明细。",
    ),
    (
        "mcp.error.unknown_tool",
        "No tool with that name is registered; check the tool list.",
        "没有注册这个名称的工具，请对照工具列表再调用。",
    ),
    (
        "mapper.result_map.not_found",
        "The statement names a resultMap that no mapper document defines, so its columns cannot be mapped.",
        "语句引用的 resultMap 在所有 mapper 文档里都找不到，结果列映射不出来。检查 id，或补上这个 resultMap。",
    ),
    // Lane L2 (W2): the `test` fail-open policy, `<selectKey>`, the nesting
    // guard and the empty `<foreach>`.
    (
        "ognl.test.unresolved",
        "This condition's expression could not be evaluated, so the branch was expanded as if it were true. The statement below may carry one more condition than the running application would add; switch the condition off in the preview to see the other shape.",
        "这个条件的表达式没能求值，已按「成立」展开。下面的 SQL 可能比运行时多一个条件；在预览里把这个条件关掉即可看到另一种形态。",
    ),
    (
        "xml.select_key.skipped",
        "<selectKey> is not part of this statement: MyBatis sends it as a separate query before or after the insert, so it is left out of the previewed SQL.",
        "`<selectKey>` 不属于这条语句的 SQL：MyBatis 会在 insert 前后单独发一次，所以预览结果里不含它。",
    ),
    // Lane L-A (C-57): <selectKey> where the DTD does not allow it.
    (
        "xml.select_key.illegal_position",
        "<selectKey> appears where the mapper DTD does not allow it (only directly inside <insert> / <update>). It was left out of the preview, but MyBatis refuses to load the whole mapper file at runtime. Move it directly under the statement.",
        "<selectKey> 写在了 mapper DTD 不允许的位置（只能直接写在 <insert> / <update> 下）。预览里已把它摘掉，但 MyBatis 运行时会整份 mapper 加载失败。请把它移到语句的直接子级。",
    ),
    // Lane L-A (C-10): iBatis compare value cannot be converted to the declared jdbcType.
    (
        "ibatis.compare.unconvertible",
        "The compare value could not be converted to the declared jdbcType, so the condition was treated as not satisfied.",
        "比较值无法换算成声明的 jdbcType，这个条件按「不成立」处理。",
    ),
    (
        "xml.too_deep",
        "The statement nests deeper than this renderer walks, so no SQL was produced. Flatten the nested <if> / <trim> / <foreach> blocks (the limit is far above anything a mapper needs).",
        "这条语句的嵌套层数超过了渲染器能安全展开的深度，所以没有产出 SQL。请把嵌套的 <if> / <trim> / <foreach> 拍平（上限远高于正常 mapper 的写法）。",
    ),
    (
        "xml.foreach.empty",
        "The collection this <foreach> iterates is empty, so it contributed nothing — the SQL is missing that IN list and is not runnable.",
        "这个 `<foreach>` 的集合是空集合，因此什么也没产出——SQL 缺了这段 IN 列表，不能直接执行。",
    ),
    // Lane L6 (W4-W6): the UI workbench and the log panel's export, presets,
    // diagnostics and history entries. `t_in` reads this table, so a key here is
    // translated in both languages; the settings pages' `locales/*.json` files
    // are the settings lane's half of the contract (§11.2).
    (
        "view.logs.status.export_empty",
        "Nothing to export: no visible row carries a statement.",
        "没有可导出的内容：当前可见行里没有语句。",
    ),
    (
        "view.logs.status.export_saved",
        "Exported the visible rows",
        "已导出可见行",
    ),
    ("view.logs.export.title", "SQL log export", "SQL 日志导出"),
    (
        "view.logs.export.menu",
        "Export visible rows",
        "导出可见行集",
    ),
    (
        "view.logs.export.sql",
        "SQL file (.sql)",
        "SQL 文件（.sql）",
    ),
    ("view.logs.export.csv", "Spreadsheet (.csv)", "表格（.csv）"),
    // E-17 (T-对齐原版 W3-9): the two shapes the reference's export menu has
    // on top — tab separated for tools that do not read CSV, and the plain
    // one-block-per-statement text.
    (
        "view.logs.export.tsv",
        "Tab-separated (.tsv)",
        "制表符分隔（.tsv）",
    ),
    (
        "view.logs.export.txt",
        "Plain text (.txt)",
        "纯文本（.txt）",
    ),
    (
        "view.logs.export.md",
        "Markdown table (.md)",
        "Markdown 表格（.md）",
    ),
    (
        "view.logs.export.json",
        "JSON array (.json)",
        "JSON 数组（.json）",
    ),
    (
        "view.workbench.status.export_saved",
        "Saved to {0}",
        "已导出到 {0}",
    ),
    (
        "view.workbench.status.export_cancelled",
        "Export cancelled",
        "已取消导出",
    ),
    // Wrapper lane (w4): the fragment/limit families it added. The three
    // wrapper keys above predate it; these four are appended at the table's end
    // per the lane contract.
    (
        "wrapper.limit_param",
        "limit() got a runtime row count; the statement renders it as ?",
        "limit() 的行数是运行期取值，语句里按 ? 渲染",
    ),
    (
        "wrapper.limit_dialect_gated",
        "The dialect has no UPDATE/DELETE … LIMIT clause, so the row limit is not rendered",
        "该方言不支持 UPDATE/DELETE … LIMIT，行数限制未渲染",
    ),
    (
        "wrapper.last_placeholder",
        "The last() fragment carries hand-written ? without a bound value",
        "last() 片段里有手写的 ?，MyBatis-Plus 不会为它绑定值",
    ),
    (
        "wrapper.select_filter_unsupported",
        "A selectFilter predicate could not be read statically; the entity's whole column list is selected",
        "selectFilter 的谓词静态读不出来，已按该实体全列选择",
    ),
    // MCP gate and project access (裁决 3 / D-13). The wording matches what
    // this build can actually do: the tool stays in the agent's list and the
    // call is refused (see `mcp::mod` and docs/upstream/T8-4).
    (
        "mcp.error.disabled",
        "MCP tools are turned off in this plugin's settings (mcp.enabled), so the call was refused. The tool still appears in the tool list; turning the switch back on is what makes it answer again.",
        "插件设置里关掉了 MCP 工具（mcp.enabled），因此这次调用被拒绝。工具仍会出现在工具列表里，重新打开开关后才会恢复应答。",
    ),
    (
        "mcp.error.tool_disabled",
        "This tool is named in mcp.disabledTools, so the call was refused. Remove it from that list to let the agent use it again.",
        "这个工具在 mcp.disabledTools 清单里，因此调用被拒绝。把它从清单里去掉即可恢复。",
    ),
    (
        "mcp.error.no_project",
        "The call needs the invoking window's project (a file path or the saved SQL history) and this window has none. Open the project folder first.",
        "这次调用需要当前窗口打开的项目（读取文件路径或已保存的 SQL 历史），而这个窗口没有项目。请先打开项目目录。",
    ),
    (
        "mcp.error.file_unreadable",
        "The project file the call named could not be read. Check the path, or whether the file still exists in the project.",
        "调用指定的项目文件读不到。请检查路径，或确认这个文件还在项目里。",
    ),
    (
        "mcp.error.path_rejected",
        "The file path was refused: a `..` segment or a file outside the project root is never read. Use a path inside the project.",
        "文件路径被拒绝：带 `..` 或指向项目外的路径一律不读。请改用项目内的路径。",
    ),
    (
        "mcp.error.denied",
        "The plugin was refused the project.read capability this call needs. Grant it in Settings › Plugins, or run the call on text you paste in instead.",
        "这次调用需要的 project.read 权限被拒绝。可在「设置 › 插件」里授权，或改为把文本贴进参数里再调用。",
    ),
    // B-14 (lane W10): the status bar's diagnosis segment. One template, filled
    // by the page from the agent's heartbeat counters (`AgentHealth`), so an
    // empty list with a live socket says *why* instead of staying a mystery.
    // `{weavable}` classes the agent could rewrite, `{woven}` classes it did
    // rewrite, `{failed}` rewrites that failed, `{matched}` hook targets hit,
    // `{unmodifiable}` targets the class refused, `{gate}` 1 = the CONFIG
    // watchdog stopped capture, `{dropped}` events the agent's ledger dropped.
    (
        "view.logs.status.health_why",
        "why no data: weavable {weavable} · woven {woven} · failed {failed} · matched {matched} · unmodifiable {unmodifiable} · skipped by version {skipped} · interface-woven {interface} · watchdog {gate} · dropped {dropped}",
        "为什么没数据：可织入 {weavable} · 已织入 {woven} · 织入失败 {failed} · 命中 {matched} · 不可修改 {unmodifiable} · 版本闸跳过 {skipped} · 接口兜底织入 {interface} · 看门狗 {gate} · 丢弃 {dropped}",
    ),
    // E-16 (T-对齐原版 W2-10): the diagnosis segment's cause notes and its
    // next step. The reference's `log.diag.*` family (`CaptureDiagnostics.kt`
    // `attachCoverageNotes`): each note states one fact the heartbeat counters
    // prove, and the hint names the one action that fits the cause.
    (
        "view.logs.diag.attach_zero",
        "attach matched no driver — the enhanced channel has no event source this session",
        "attach 未命中任何驱动——增强捕获本次会话没有事件来源",
    ),
    (
        "view.logs.diag.attach_no_weave",
        "attach matched {matched} driver(s) but wove none (weavable {weavable} / woven {woven})",
        "attach 命中 {matched} 个驱动但未织入（可织 {weavable} / 已织 {woven}）",
    ),
    (
        "view.logs.diag.attach_skipped_version",
        "{n} class(es) skipped: class-file version too high",
        "{n} 个类因类文件版本过高被跳过",
    ),
    (
        "view.logs.diag.attach_failed",
        "attach failed on {n} class(es) (the JVM refused retransform)",
        "attach 失败 {n} 个类（JVM 拒绝重转换）",
    ),
    (
        "view.logs.diag.attach_catch_all_killed",
        "interface fallback tripped (fell back to the whitelist after repeated failures)",
        "接口兜底已熔断（连续失败后整体退回白名单）",
    ),
    (
        "view.logs.diag.attach_interface",
        "interface fallback matched {n} driver(s)",
        "接口兜底匹配 {n} 个驱动",
    ),
    (
        "view.logs.diag.attach_unregistered",
        "unregistered JDBC implementation found: {names} (not on the driver whitelist; woven through the interface fallback only)",
        "发现未登记的 JDBC 驱动类：{names}（未纳入驱动白名单，增强仅靠接口兜底）",
    ),
    (
        "view.logs.diag.blind",
        "blind-spot implementation class: {names} (the agent cannot see its statements; capture them from the console log instead)",
        "盲区实现类：{names}（agent 看不到它的语句；请改用控制台日志捕获）",
    ),
    (
        "view.logs.diag.nest_stale",
        "{n} nested class(es) not re-transformed (a stale nest member)",
        "{n} 个嵌套类未重新转换（嵌套成员过期）",
    ),
    (
        "view.logs.diag.assemble_failed",
        "{n} statement(s) could not be assembled (a frame arrived without its SQL)",
        "{n} 条语句组装失败（帧到了但没有 SQL）",
    ),
    (
        "view.logs.diag.suppressed",
        "suppressed by your own rules: {n} (see “Manage suppress rules”)",
        "被自建屏蔽规则拦了 {n} 条（见「管理屏蔽规则」）",
    ),
    // The three next steps, in the reference's order.
    (
        "view.logs.diag.hint.gate",
        "next: start capture again — the agent stopped because it never got its CONFIG",
        "下一步：重新开始捕获——agent 没收到 CONFIG 才自停的",
    ),
    (
        "view.logs.diag.hint.no_source",
        "next: the agent matched nothing — check that the JDBC driver is on the agent's whitelist, then restart the application with the agent",
        "下一步：agent 一个驱动都没命中——确认 JDBC 驱动在 agent 白名单里，再带 agent 重启应用",
    ),
    (
        "view.logs.diag.hint.no_weave",
        "next: drivers matched but nothing wove — check the class-file version gate and the JVM's retransform refusals above",
        "下一步：命中了驱动却没织上——对照上面的版本闸与 JVM 拒绝重转换计数",
    ),
    (
        "view.logs.diag.hint.no_sql",
        "next: hooks are woven — trigger a query in the application, or check that your suppress rules are not hiding every row",
        "下一步：钩子已装好——在应用里触发一次查询，或检查屏蔽规则是否拦掉了所有行",
    ),
    // B-18 (lane W10): the empty state is an action row, not a dead end. Three
    // entries, each a real path to data: start the enhanced channel, convert a
    // pasted console log, or copy a sample log to paste there.
    (
        "view.logs.empty.action_capture",
        "Enable enhanced capture",
        "启用增强捕获",
    ),
    (
        "view.logs.empty.action_log_to_sql",
        "Open \"Log → SQL\"",
        "打开「日志转 SQL」",
    ),
    (
        "view.logs.empty.action_copy_example",
        "Copy a sample log",
        "复制示例日志",
    ),
    // B-15 (lane W10): the N+1 summary strip an `⨉N` badge opens. One template
    // for the whole line — `{count}` statements, the first and the last time,
    // and the threads they ran on — plus the entry that closes it.
    (
        "view.logs.n1.summary",
        "N+1 group: {count} statements · {first} → {last} · threads: {threads}",
        "N+1 同组：{count} 条 · {first} → {last} · 线程：{threads}",
    ),
    ("view.logs.n1.back", "Back to all", "返回全部"),
    (
        "view.logs.row.actual_sql",
        "ShardingSphere routing SQL",
        "ShardingSphere 路由 SQL",
    ),
    (
        "view.logs.n1.expand",
        "Show this N+1 group's summary",
        "查看该 N+1 同组摘要",
    ),
    // The text `copy-example` puts on the clipboard: a plain MyBatis console-log
    // block, which is exactly what the "Log → SQL" tab parses. Same in both
    // languages on purpose — it is sample *log output*, not prose.
    (
        "view.logs.empty.example",
        "2026-01-01 10:00:00.123 DEBUG [http-nio-8080-exec-1] c.a.mapper.UserMapper.selectById : ==>  Preparing: SELECT id, name FROM user WHERE id = ?\n2026-01-01 10:00:00.124 DEBUG [http-nio-8080-exec-1] c.a.mapper.UserMapper.selectById : ==> Parameters: 1(Long)\n2026-01-01 10:00:00.125 DEBUG [http-nio-8080-exec-1] c.a.mapper.UserMapper.selectById : <==      Total: 1",
        "2026-01-01 10:00:00.123 DEBUG [http-nio-8080-exec-1] c.a.mapper.UserMapper.selectById : ==>  Preparing: SELECT id, name FROM user WHERE id = ?\n2026-01-01 10:00:00.124 DEBUG [http-nio-8080-exec-1] c.a.mapper.UserMapper.selectById : ==> Parameters: 1(Long)\n2026-01-01 10:00:00.125 DEBUG [http-nio-8080-exec-1] c.a.mapper.UserMapper.selectById : <==      Total: 1",
    ),
    // B-02 (lane W12): the preview toolbar's "执行计划". The report itself is
    // the `explain` command's and goes to Output; these are the status line's
    // three outcomes plus the two cases that stop it earlier.
    (
        "view.workbench.explain.note",
        "Runs the explain report (read-only gate, engine probe, what a plan still needs) into the Output channel; this build configures no connection, so no plan is fetched.",
        "把执行计划报告（只读校验、引擎探测、计划还缺什么）写入 Output；本构建未配置连接，因此不会取回计划。",
    ),
    (
        "view.workbench.status.explain_empty",
        "Nothing to explain: render a statement first.",
        "没有可分析执行计划的语句：请先解析预览。",
    ),
    (
        "view.workbench.status.explain_no_window",
        "Explain needs the window the panel runs in, and this page was mounted without one.",
        "执行计划需要面板所在窗口的上下文，当前页面没有。",
    ),
    (
        "view.workbench.status.explain_refused",
        "The statement is refused before any engine starts",
        "语句在启动引擎前就被拒绝",
    ),
    (
        "view.workbench.status.explain_written",
        "The explain report is in the Output channel.",
        "执行计划报告已写入 Output。",
    ),
    (
        "view.workbench.status.explain_no_connection",
        "This build holds no connection setting, so no plan was fetched; give sqlv_explain one to get it.",
        "本构建不保存连接，未取回计划；需要计划请把连接传给 sqlv_explain。",
    ),
    // B-01 (lane W12): the "more" fold's AI-context pair and its blast-radius
    // entry. The AI block is local text on the clipboard — there is no AI
    // channel and nothing leaves the machine; the blast radius is what the text
    // alone decides, never a row count.
    (
        "view.workbench.action.ai_context",
        "Copy as AI context",
        "复制为 AI 上下文",
    ),
    (
        "view.workbench.action.ai_context_ids",
        "Copy as AI context (with table and column names)",
        "复制为 AI 上下文（含表列名）",
    ),
    (
        "view.workbench.action.dml_impact",
        "Estimate blast radius",
        "预估影响面",
    ),
    (
        "view.workbench.ai_context.note",
        "A structured text block for the clipboard: dialect, type, confidence, parameters and the statement.",
        "复制到剪贴板的结构化文本：方言、类型、置信度、参数与语句。",
    ),
    (
        "view.workbench.ai_context.note_idents",
        "The same block plus the table, statement id, source, column list and dynamic branches.",
        "同上，并附上表名、语句 id、来源、列名与动态分支。",
    ),
    (
        "view.workbench.dml_impact.note",
        "The statement's class and write-safety findings; the row count would need a query, which this plugin never runs.",
        "按语句类别与写安全规则给出影响面；行数需要执行查询，本插件从不执行 SQL。",
    ),
    (
        "view.workbench.status.ai_context_empty",
        "Nothing to copy: render a statement first.",
        "没有可复制的内容：请先解析预览。",
    ),
    (
        "view.workbench.status.ai_context_copied",
        "Copied the AI context block (statement, dialect, parameters).",
        "已复制 AI 上下文文本（语句、方言、参数）。",
    ),
    (
        "view.workbench.status.ai_context_copied_idents",
        "Copied the AI context block, with table and column names.",
        "已复制 AI 上下文文本，含表名与列名。",
    ),
    (
        "view.workbench.status.dml_empty",
        "Nothing to estimate: render a statement first.",
        "没有可估算的语句：请先解析预览。",
    ),
    ("view.workbench.status.dml_impact", "Blast radius", "影响面"),
    ("view.workbench.status.dml_class", "class", "类别"),
    (
        "view.workbench.status.dml_unbounded",
        "writes without WHERE (every row)",
        "无 WHERE 的写（全表）",
    ),
    (
        "view.workbench.status.dml_destructive",
        "destructive statement",
        "破坏性语句",
    ),
    (
        "view.workbench.status.dml_no_findings",
        "no write-safety finding",
        "无写安全提示",
    ),
    ("view.workbench.status.dml_findings", "findings", "提示"),
    (
        "view.workbench.status.dml_needs_query",
        "the row count needs a query, which this plugin never runs",
        "行数需要执行查询，本插件从不执行 SQL",
    ),
    // R-E: the preview panel's own sentences (lane L-F, requested in
    // `docs/registration/L-F-preview-panel.md` §1). They used to live in two
    // places — `workbench.rs`'s `preset_text(zh, en)` for the status lines and
    // `web/preview.js`'s `PV_TEXT` for the page's labels — so the same sentence
    // could drift between the host and the page. The table is the one place
    // now: the host prints these directly and ships the page's share of them in
    // `tabs.preview.labels` (`t()`).
    //
    // B-55 / B-56: the degradation strip's count and its three copy tiers.
    ("view.workbench.banner.count", "{0} items", "共 {0} 条"),
    (
        "view.workbench.copy.diagnostics",
        "Copy diagnostics",
        "复制诊断信息",
    ),
    ("view.workbench.copy.warnings", "Copy warnings", "复制警示"),
    ("view.workbench.copy.error", "Copy error", "复制错误信息"),
    // B-61: the two sides of "compare with the last render".
    (
        "view.workbench.diff.previous",
        "previous render",
        "上次渲染",
    ),
    ("view.workbench.diff.current", "current render", "本次渲染"),
    (
        "view.workbench.status.diff_vs_previous",
        "diff opened: previous render vs current render",
        "已打开对比：上次渲染 ↔ 本次渲染",
    ),
    // B-57: the "incl. fixed" scope and the fixed-condition mark.
    (
        "view.workbench.conditions.fixed_scope",
        "incl. fixed",
        "含固定",
    ),
    (
        "view.workbench.conditions.fixed_tag",
        "fixed condition",
        "固定条件",
    ),
    (
        "view.workbench.conditions.fixed_note",
        "Fixed condition: it has no switch and always takes part at runtime; Select all / none leaves it alone unless \"incl. fixed\" is ticked",
        "固定条件：没有判断开关，运行时恒参与；「全选 / 全不选」不动它，勾选「含固定」后才一并处理",
    ),
    // B-41 / B-42: named parameter schemes. Every message a scheme op can end
    // on is here, including the three storage refusals: a reader who just named
    // a scheme must never lose it silently.
    (
        "view.workbench.status.preset_saved",
        "scheme \"{0}\" saved",
        "已保存方案「{0}」",
    ),
    (
        "view.workbench.status.preset_applied",
        "scheme \"{0}\" applied",
        "已套用方案「{0}」",
    ),
    (
        "view.workbench.status.preset_renamed",
        "renamed to \"{0}\"",
        "已重命名为「{0}」",
    ),
    (
        "view.workbench.status.preset_deleted",
        "the scheme was deleted",
        "已删除方案",
    ),
    (
        "view.workbench.status.preset_name_required",
        "a scheme needs a name",
        "方案名不能为空",
    ),
    (
        "view.workbench.status.preset_no_values",
        "there are no parameter values to save",
        "当前没有参数值可保存",
    ),
    (
        "view.workbench.status.preset_full",
        "the scheme list is full ({0}); delete one first",
        "命名方案已到上限（{0} 个），请先删除一个",
    ),
    (
        "view.workbench.status.preset_too_large",
        "the scheme is too large (over {0} bytes) and was not saved",
        "方案太大（超过 {0} 字节），未保存",
    ),
    (
        "view.workbench.status.preset_storage_refused",
        "the scheme was not saved: the plugin storage refused the write",
        "命名方案未能保存：插件的 storage 拒绝了这次写入",
    ),
    (
        "view.workbench.status.preset_missing",
        "no such scheme (it may have been deleted)",
        "方案不存在（可能已被删除）",
    ),
    (
        "view.workbench.status.preset_duplicate",
        "a scheme named \"{0}\" already exists",
        "已有同名方案「{0}」",
    ),
    (
        "view.workbench.status.preset_no_rows",
        "this render has no parameter rows to fill",
        "当前预览没有参数行可套用",
    ),
    (
        "view.workbench.status.preset_no_method",
        "this render names no method to bind to (open it from a file or a table first)",
        "当前预览没有可绑定的方法（请从文件或数据表渲染后再绑定）",
    ),
    (
        "view.workbench.status.preset_bound",
        "bound to this statement",
        "已绑定到当前方法",
    ),
    (
        "view.workbench.status.preset_unbound",
        "the binding was cleared",
        "已取消绑定",
    ),
    // B-43 / B-44: the multi-value dialog and the batch INSERT's column ticks.
    (
        "view.workbench.multi.paste",
        "Paste multiple values",
        "粘贴多个值",
    ),
    (
        "view.workbench.multi.edit",
        "Edit multiple values",
        "编辑多个值",
    ),
    (
        "view.workbench.multi.hint",
        "One value per line, or comma separated; a whole IN ('a','b') loses its wrapper",
        "一行一个值，或用逗号分隔；整段 IN ('a','b') 会自动剥掉外壳",
    ),
    ("view.workbench.multi.dedup", "De-duplicate", "去重"),
    ("view.workbench.multi.count", "{0} items", "已识别 {0} 项"),
    (
        "view.workbench.status.not_batch_insert",
        "this statement is not a batch INSERT with a column list",
        "当前语句不是可勾选列的批量 INSERT",
    ),
    (
        "view.workbench.status.batch_keep_one",
        "keep at least one column",
        "批量 INSERT 至少保留一列",
    ),
    // B-45: the share dialog's four formats and the diagnostics switch.
    ("view.workbench.share.title", "Share", "分享"),
    (
        "view.workbench.share.markdown",
        "Markdown code block",
        "Markdown 代码块",
    ),
    (
        "view.workbench.share.table",
        "Markdown table",
        "Markdown 表格",
    ),
    (
        "view.workbench.share.sql",
        "Executable SQL (with parameters)",
        "可执行 SQL（含参数）",
    ),
    (
        "view.workbench.share.html",
        "HTML (can be saved)",
        "HTML（可落盘）",
    ),
    (
        "view.workbench.share.diagnostics",
        "Attach diagnostics",
        "附诊断信息",
    ),
    (
        "view.workbench.share.diagnostics.note",
        "Adds the confidence, dialect, warnings and performance advice",
        "把置信度、方言、警示与性能建议一并附上",
    ),
    // B-60 / B-62 / D-23b: the plan tab, the rollback plan and the Query
    // Console entry. `action.rollback` and `rollback.note` already existed for
    // the older rollback entry; both texts are updated here because the panel
    // now really builds the plan (from the wrapper chain's primary key).
    ("view.workbench.tab.plan", "Plan", "执行计划"),
    (
        "view.workbench.plan.unavailable",
        "Plan unavailable",
        "计划不可用",
    ),
    (
        "view.workbench.plan.next_connect",
        "next: connect a data source (this plugin holds no connection; call sqlv_explain with connection arguments)",
        "下一步：连接数据源（本插件不持有连接，可用 sqlv_explain 并给出连接参数）",
    ),
    (
        "view.workbench.status.rollback_planned",
        "rollback plan built (read-only: this plugin runs no SQL — copy it into a database console)",
        "已生成回滚计划（只读：本插件不执行 SQL，请复制到数据库控制台执行）",
    ),
    (
        "view.workbench.status.rollback_no_table",
        "a rollback plan needs the table and its primary key: this render is not an entity wrapper chain, so none is built (no table is guessed)",
        "回滚计划需要表与主键信息：当前预览不来自实体 wrapper 链，无法生成（不猜表名）",
    ),
    (
        "view.workbench.status.rollback_copied",
        "rollback plan copied (read-only: this plugin runs no SQL)",
        "已复制回滚计划（只读：本插件不执行 SQL）",
    ),
    (
        "view.workbench.action.open_console",
        "Open in Query Console",
        "在 Query Console 打开",
    ),
    (
        "view.workbench.open_console.note",
        "Fills the current SQL into the IDE Query Console without running it (falls back to the clipboard when no data source is bound)",
        "把当前 SQL 预填进 IDE 的 Query Console，只预填、不执行（没有数据源绑定时改为复制到剪贴板）",
    ),
    (
        "view.workbench.status.console_no_source",
        "this build holds no data source, so no Query Console can be opened here: the SQL is on the clipboard — paste it into a Query Console (you press Run; this plugin runs nothing)",
        "本构建没有数据源绑定，开不出 Query Console：已把当前 SQL 复制到剪贴板，请粘贴到 Query Console（预填后由你按 Run，本插件不执行）",
    ),
    // W16: the log panel's tab strip compresses its five labels and, once a
    // label is cut down, offers this entry to read every title unclipped
    // (`web/log-panel.html`, `syncTabMore` / `renderTabMoreMenu`). The page
    // falls back to the English text; the key is here so the string lives in
    // the one text table like every other caption.
    ("view.logs.tab.more", "All tabs", "全部页签"),
    // The table-node file generator (`generate-crud-files`, lane
    // `lane/table-crud`). The summary's status tokens (`created`,
    // `skipped-existing`, `refused`) are deliberately not here: they are the
    // machine-readable column a user diffs against their working tree, and the
    // text around them is what carries the language.
    (
        "crud.file.header.never_overwrites",
        "an existing file is skipped, never overwritten; nothing outside the three roots above is written",
        "已存在的文件一律跳过、绝不覆盖；只写上面三个根目录内的路径",
    ),
    (
        "crud.file.error.package_empty",
        "No file is generated: the package name is empty. Fill in `gen.java.package` under Settings › Tools › MyBatis SQL Visualizer first — this command does not guess a package.",
        "不生成任何文件：包名为空。请先在「设置 › 工具 › MyBatis SQL Visualizer」里填好「生成源码的包名」（gen.java.package），本命令不猜包名。",
    ),
    (
        "crud.file.error.package_invalid",
        "No file is generated: the package name is not a Java package name (every segment starts with a letter, `_` or `$`).",
        "不生成任何文件：包名不是合法的 Java 包名（每一段都要以字母、`_` 或 `$` 开头）。",
    ),
    (
        "crud.file.error.dir_empty",
        "No file is generated: one of the three generation directories is empty.",
        "不生成任何文件：三个生成目录里有一个是空的。",
    ),
    (
        "crud.file.error.dir_outside",
        "No file is generated: a generation directory is an absolute path, or climbs out of the project root with `..`.",
        "不生成任何文件：某个生成目录是绝对路径，或者用 `..` 爬出了工程根。",
    ),
    (
        "crud.file.error.path_outside",
        "The composed path would land outside the project root, so it was not written.",
        "拼出来的路径会落到工程根之外，因此没有写入。",
    ),
    (
        "crud.file.error.name_invalid",
        "The table name yields no Java class name, so this table was skipped.",
        "表名推不出 Java 类名，这张表被跳过。",
    ),
    (
        "crud.file.error.write_failed",
        "The host refused to write this file: the path is a directory, an editor holds unsaved changes for it, or the disk write failed.",
        "宿主拒绝写这个文件：路径是目录、编辑器里有未保存的改动，或者磁盘写入失败。",
    ),
    (
        "crud.file.error.exists_failed",
        "The host could not answer whether this file already exists, so nothing was written over it.",
        "宿主无法回答这个文件是否已存在，因此没有覆盖任何内容。",
    ),
    (
        "crud.file.refused",
        "The `project.write` permission is not granted, so no file was written. Every file's content is printed in the Output tab — copy it into place by hand, or grant the permission and run the command again.",
        "未授予 `project.write` 权限，因此一个文件都没有写。三份内容已原样打印在输出页，可以自行粘贴到对应位置；也可以在权限面板授予后重跑本命令。",
    ),
    (
        "crud.file.note.no_primary_key",
        "the source reports no primary-key column, so no `@TableId` was generated",
        "数据源没有报告主键列，因此未生成 `@TableId`",
    ),
    (
        "crud.file.note.composite_primary_key",
        "the table has several primary-key columns and MyBatis-Plus has a single `@TableId`, so none was generated",
        "这张表有多个主键列，而 MyBatis-Plus 只有一个 `@TableId`，因此一个都没生成",
    ),
    (
        "crud.file.note.unmapped",
        "this column type has no Java type mapping, so the field is `String` and its javadoc carries the original type after `unmapped:`",
        "这个列类型没有 Java 类型映射，字段用 `String`，并在 javadoc 里以 `unmapped:` 标出原类型",
    ),
    (
        "crud.file.note.column_renamed",
        "the column name carries no Java identifier characters, so the field is named `column<n>`; `@TableField` keeps the real column name",
        "列名里没有可用的 Java 标识符字符，字段名取 `column<n>`；`@TableField` 保留了真实列名",
    ),
    (
        "crud.file.note.no_columns",
        "the source reported no columns, so this table produces no file",
        "数据源没有报告任何列，这张表不生成文件",
    ),
    (
        "crud.file.note.partial",
        "tables could not be generated; the failed lines above name each one",
        "张表未能生成，见上面逐条失败的行",
    ),
    (
        "crud.file.note.capped",
        "the selection is longer than one run reads; the tables past the cap were not attempted",
        "选中的表超过一次处理的上限，超出的表未处理",
    ),
    // L6 rename (API 1.21). Every refusal is one of these sentences: a rename
    // that cannot be proven safe stops with a reason instead of applying half
    // of a mapper pair. The detail (a path or an id) is appended by
    // `providers::rename`; the sentence itself stays here.
    (
        "rename.bad_name",
        "That is not a valid Java identifier.",
        "这不是合法的 Java 标识符。",
    ),
    (
        "rename.not_a_target",
        "The caret is not on a mapper method, a statement id or a result map id.",
        "光标不在 Mapper 方法名、statement id 或 resultMap id 上。",
    ),
    (
        "rename.read_only",
        "This document is read-only, so it cannot be renamed:",
        "这是只读文档，不能重命名：",
    ),
    (
        "rename.no_project",
        "The file is not inside an open project:",
        "该文件不在任何打开的工程里：",
    ),
    (
        "rename.cross_root",
        "Refusing to rename across project roots:",
        "跨工程根，拒绝重命名：",
    ),
    (
        "rename.unreadable",
        "Could not read the file to update, so its ranges cannot be checked:",
        "读不到要改的文件，无法核对编辑范围：",
    ),
    (
        "rename.conflict",
        "The new name is already declared in this namespace:",
        "这个命名空间里已经有同名声明：",
    ),
    (
        "rename.ambiguous",
        "The declaration is ambiguous (declared more than once in the namespace):",
        "声明不唯一（同一命名空间里声明了多次）：",
    ),
    (
        "rename.unpaired",
        "The mapper interface has no method with that name, so the pair cannot be kept in step:",
        "Mapper 接口里没有该方法，无法让两者保持一致：",
    ),
    (
        "rename.no_interface",
        "No mapper interface was found for this namespace, so renaming the id alone would break its callers:",
        "这个命名空间找不到 Mapper 接口，只改 id 会让调用方失效：",
    ),
    // openidea-plugins#537, third review: the cross-mapper pass reads at most
    // `MAX_CROSS_NAMESPACE_FILES` other-namespace mappers. If there are more, a
    // fully qualified reference in the file just past the cap would keep the old
    // id and only fail at runtime, so the whole rename is refused. The numbered
    // detail (real count + cap) is appended by `providers::rename`.
    (
        "rename.scan_truncated",
        "Refusing the rename: the other namespaces hold more mapper files than this pass may scan, so a fully qualified reference could be left on the old name.",
        "拒绝重命名：其它命名空间的 mapper 文件数超过本次扫描上限，可能把全限定引用留在旧名上。",
    ),
    (
        "generate_crud.dialog_unavailable",
        "The CRUD dialog could not be opened; the statements are in Output.",
        "CRUD 弹框无法打开，语句已写入 Output。",
    ),
    // The `sqlv-crud` chooser: the reference's candidate list (type to filter,
    // click to preview) and its result pane, in one declared dialog shell.
    ("view.crud.filter", "Filter statements…", "过滤语句…"),
    (
        "view.crud.note",
        "Select a statement to see its SQL. Type to filter the list.",
        "选择一条语句查看 SQL；输入文字可过滤列表。",
    ),
    (
        "view.crud.empty",
        "No statements generated.",
        "没有生成语句。",
    ),
    ("view.crud.params", "Parameters", "参数"),
    ("view.crud.copy", "Copy SQL", "复制 SQL"),
    ("view.crud.close", "Close", "关闭"),
    ("view.crud.kind.select_all", "SELECT all", "查询全部"),
    ("view.crud.kind.select_by_id", "SELECT by id", "按主键查询"),
    (
        "view.crud.kind.select_by_id_logic_delete",
        "SELECT by id (not deleted)",
        "按主键查询（未删除）",
    ),
    ("view.crud.kind.insert", "INSERT", "插入"),
    ("view.crud.kind.update_by_id", "UPDATE by id", "按主键更新"),
    (
        "view.crud.kind.update_by_id_versioned",
        "UPDATE by id (versioned)",
        "按主键更新（乐观锁）",
    ),
    ("view.crud.kind.delete_by_id", "DELETE by id", "按主键删除"),
    (
        "view.crud.kind.logic_delete_by_id",
        "Logic delete by id",
        "按主键逻辑删除",
    ),
    ("view.crud.kind.batch_insert", "Batch INSERT", "批量插入"),
    // API 1.23 `ui.message` (T-接入API122-124 §二 lane L4): the `build-info`
    // command's info dialog. The title reuses the manifest's own wording for
    // the action (`plugin.toml` `build-info` / locales `构建号`), so the box the
    // button raises is named the same as the button that raised it. The three
    // placeholders are filled at the call — `{0}` the MPV-Build stamp, `{1}` its
    // UTC wall clock, `{2}` the plugin version — the same facts the Output rows
    // carry, so the dialog and the tab never disagree.
    ("cmd.build_info.title", "Build number", "构建号"),
    (
        "cmd.build_info.body",
        "MPV-Build: {0} ({1})\nversion: {2}\nReport this number when filing an issue so same-day rebuilds can be told apart.",
        "MPV-Build：{0}（{1}）\n版本：{2}\n反馈问题时请附上这个构建号，同一天多次构建的版本才能区分开。",
    ),
    // The dialog is best-effort: the host refuses `message` when the window is
    // closing or the request is cancelled, which says nothing about the build
    // number (the rows above already reached Output). One greppable host-log
    // line, no change to the command's result — the rule `view.push.degraded`
    // follows.
    (
        "cmd.build_info.refused",
        "The build number dialog was refused; the rows are in Output",
        "构建号对话框被拒；构建信息已写入 Output",
    ),
    // B-49 `settings-export` / `settings-import` (lane R-D). The export writes
    // the JSON document alone into Output, so it has no sentence of its own; the
    // box below only says where the document went. `settings-import` states the
    // platform boundary before the list: the host's `settings` interface is
    // `get` / `open` / `open-permissions` only, so a plugin cannot write a
    // setting and the list is something the user applies by hand.
    (
        "cmd.settings_export.title",
        "Settings exported",
        "已导出设置",
    ),
    (
        "cmd.settings_export.done",
        "{keys} keys written to Output as JSON. Copy them into a file to keep them; the other machine imports that file with the Settings import command.",
        "已把 {keys} 个键以 JSON 写入 Output，复制到文件即可保存；另一个机器用「导入设置」命令导入该文件。",
    ),
    (
        "cmd.settings_import.summary",
        "settings-import: {keys} keys read · {changes} to change · {same} unchanged · {unknown} unknown · {type} wrong type · {value} value not allowed",
        "导入设置：读到 {keys} 个键 · 待改 {changes} · 无差异 {same} · 未知键 {unknown} · 类型不符 {type} · 取值不合法 {value}",
    ),
    (
        "cmd.settings_import.version",
        "the document says format {version}; this build reads format {supported} and checks its keys one by one",
        "文档格式版本为 {version}，本版读的是 {supported}，仍逐键校验",
    ),
    (
        "cmd.settings_import.no_write",
        "nothing was written back: this platform gives a plugin no way to change a setting (its settings interface is read-only)",
        "没有写回任何设置：本平台不提供由插件写设置的接口（设置接口只读）",
    ),
    (
        "cmd.settings_import.next",
        "apply them by hand in Settings › Tools › MyBatis SQL Visualizer, or paste this list to an AI and let it walk you through it",
        "请在 设置 › 工具 › MyBatis SQL Visualizer 的对应页手工改，或把这份清单贴给 AI 让它带你改",
    ),
    (
        "cmd.settings_import.change",
        "- {key}: {current} → {imported}",
        "- {key}：{current} → {imported}",
    ),
    (
        "cmd.settings_import.unknown",
        "- unknown key {key}: this build declares no such setting",
        "- 未知键 {key}：本版没有这个设置项",
    ),
    (
        "cmd.settings_import.wrong_type",
        "- {key}: expected {expected}, got {got}",
        "- {key}：应为 {expected}，实际 {got}",
    ),
    (
        "cmd.settings_import.bad_value",
        "- {key}: {got} is not one of {allowed}",
        "- {key}：{got} 不在 {allowed} 之中",
    ),
    (
        "cmd.settings_import.no_changes",
        "no change: every key in the document already has that value",
        "没有差异：文档里的每个键都已是该值",
    ),
    (
        "cmd.settings_import.bad_shape",
        "the document is neither this plugin's export (an object with a settings map) nor a plain key → value object, so there is nothing to check",
        "文档既不是本插件的导出（含 settings 映射的对象），也不是纯 键 → 值 对象，因此没有可校验的内容",
    ),
    (
        "cmd.settings_import.clipboard_denied",
        "reading the clipboard was refused; grant Clipboard read in Settings › Plugins › Permissions, or pass the JSON as the command argument",
        "读取剪贴板被拒；可在 设置 › 插件 › 权限 里授予「读取剪贴板」，或把 JSON 作为命令参数传入",
    ),
    (
        "cmd.settings_import.clipboard_empty",
        "the clipboard holds no text; copy an exported settings document first, or pass the JSON as the command argument",
        "剪贴板里没有文本；请先复制一份导出的设置文档，或把 JSON 作为命令参数传入",
    ),
    // 调用栈悬停层（R-A / E-08 / E-08a / E-21）。
    //
    // `stack.jar_only` 是 E-08a 的显式标注：帧的类不在本工程索引里（源码在 JAR 里
    // 或根本不在），点了跳不过去，就把这件事写出来，而不是留一个静默的点击。
    // 2026-12-24：日志列表不再画调用栈芯片/悬停层（对齐原版，栈在 SQL 预览页），
    // `stack.title` / `stack.hint` / `stack.candidates` / `stack.candidates_hint`
    // 随之删除。
    (
        "view.logs.stack.jar_only",
        "No source in this project — cannot jump (the frame is from a JAR, or the file is outside the project)",
        "无源码，不可跳转（帧来自 JAR，或文件不在本工程内）",
    ),
    (
        "onboarding.anchor.title",
        "Preview this SQL here",
        "在这里预览这段 SQL",
    ),
    (
        "onboarding.anchor.body",
        "This file holds SQL the plugin can render. Open the preview to see the statement with its parameters filled in.",
        "这个文件里有本插件能渲染的 SQL。打开预览就能看到参数填好后的语句。",
    ),
    ("onboarding.anchor.action", "Preview now", "现在预览"),
    ("onboarding.capture.title", "SQL captured", "已捕获 SQL"),
    (
        "onboarding.capture.body",
        "Statements from this run are being recorded. Open the SQL Log panel to inspect them.",
        "插件已在记录本次运行的语句。打开 SQL 日志面板就能看到。",
    ),
    ("onboarding.capture.action", "Open SQL Log", "打开 SQL 日志"),
    (
        "onboarding.dialect.title",
        "SQL dialect is not set",
        "SQL 方言未设置",
    ),
    (
        "onboarding.dialect.body",
        "Preview falls back to a generic dialect. Pick yours in Settings › Tools › MyBatis SQL Visualizer › Dialect so quoting and paging stay correct.",
        "预览用的是通用方言。到 设置 › 工具 › MyBatis SQL Visualizer › 方言 里选一下，引号与分页才会正确。",
    ),
    // API 1.26 把设置节点从「设置 › 插件」挪到「设置 › 工具」的一次性迁移提示。
    // SETTINGS_MOVED_NOTICE_UNTIL 之后随 note_settings_moved 一并删除。
    (
        "onboarding.settingsMoved.title",
        "Settings moved",
        "设置已迁移",
    ),
    (
        "onboarding.settingsMoved.body",
        "MyBatis SQL Visualizer's settings moved to Settings › Tools › MyBatis SQL Visualizer.",
        "MyBatis SQL Visualizer 的设置已移到 设置 › 工具 › MyBatis SQL Visualizer",
    ),
    (
        "onboarding.settingsMoved.action",
        "Open settings",
        "打开设置",
    ),
    (
        "cmd.open_settings.path_hint",
        "Settings › Tools › MyBatis SQL Visualizer",
        "设置 › 工具 › MyBatis SQL Visualizer",
    ),
    ("cmd.feedback.title", "Feedback", "问题反馈"),
    (
        "cmd.feedback.body",
        "The issue page is open in your browser with the version and build number filled in.",
        "已在浏览器打开反馈页，版本与构建号已填好。",
    ),
    (
        "cmd.feedback.fell_back",
        "The browser could not be opened: the link is in Output and on the clipboard.",
        "打不开浏览器；链接已写入 Output 并放进剪贴板。",
    ),
    (
        "cmd.feedback.copy_refused",
        "Copying to the clipboard was refused; copy the link from Output.",
        "复制到剪贴板被拒；请从 Output 里复制链接。",
    ),
];

/// Localised text for `key` in the IDE's current UI language.
pub fn t(key: &str) -> String {
    t_in(&host::locale(), key)
}

/// True when the IDE's UI language is Chinese. Render reasons carry both a
/// translated line (the `message_key`'s text) and the renderer's English
/// context sentence; the UI keeps the stable `[key]` prefix either way, so
/// only this helper decides how much of each shows.
pub fn is_chinese() -> bool {
    host::locale().to_ascii_lowercase().starts_with("zh")
}

/// The text after `[key] ` in a render-reason line: the key's translated
/// sentence with the renderer's English context sentence in parentheses
/// (that sentence carries the concrete method/field/entity names), or the
/// English sentence as-is in an English IDE.
pub fn reason_body(key: &str, detail: &str) -> String {
    if is_chinese() {
        format!("{}（{}）", t(key), detail)
    } else {
        detail.to_string()
    }
}

/// The same lookup for an explicit locale tag (pure; used by tests).
pub fn t_in(locale: &str, key: &str) -> String {
    let chinese = locale.to_ascii_lowercase().starts_with("zh");
    TABLE
        .iter()
        .find(|(known, _, _)| *known == key)
        .map(|(_, en, zh)| {
            if chinese {
                (*zh).to_string()
            } else {
                (*en).to_string()
            }
        })
        .unwrap_or_else(|| key.to_string())
}

/// Every key with a translation, in table order.
pub fn known_keys() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|(key, _, _)| *key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn every_known_key_is_translated_in_both_languages() {
        for key in known_keys() {
            let en = t_in("en", key);
            let zh = t_in("zh-CN", key);
            assert_ne!(en, key, "English text missing for {key}");
            assert_ne!(zh, key, "Chinese text missing for {key}");
            assert!(!en.is_empty(), "empty English text for {key}");
            assert!(!zh.is_empty(), "empty Chinese text for {key}");
        }
    }

    /// The manifest's `title` for command `id`, exactly as the host shows it in
    /// the menus. Read from `plugin.toml`, not copied into the test: a rename
    /// there has to break the sentence that names it, not the test.
    fn manifest_title(id: &str) -> String {
        let manifest = include_str!("../plugin.toml");
        let entry = format!("id = \"{id}\"");
        let start = manifest
            .find(&entry)
            .unwrap_or_else(|| panic!("plugin.toml declares no command `{id}`"));
        let rest = &manifest[start + entry.len()..];
        let title = rest
            .split_once("title = \"")
            .unwrap_or_else(|| panic!("plugin.toml declares no title for `{id}`"))
            .1;
        title[..title.find('"').expect("the title is quoted")].to_string()
    }

    /// The language pack's translation of menu title `title`, exactly as the
    /// host renders it. Read from `locales/zh-CN.json` for the same reason.
    fn localized_title(title: &str) -> String {
        let pack = include_str!("../locales/zh-CN.json");
        let entry = format!("\"{title}\": \"");
        let start = pack
            .find(&entry)
            .unwrap_or_else(|| panic!("locales/zh-CN.json has no translation for `{title}`"));
        let rest = &pack[start + entry.len()..];
        rest[..rest.find('"').expect("the translation is quoted")].to_string()
    }

    /// A refusal that tells the reader which menu item to use must name that
    /// item the way the menu spells it.
    ///
    /// It used to say 「捕捉 › 打开日志」 / `Capture › Open Log`: 「捕捉」 is a
    /// top-level menu this plugin never had, and the item itself is 「打开捕获日志」
    /// (`Open Capture Log`). Read literally, the instruction led nowhere.
    #[test]
    fn the_source_file_refusal_names_the_menu_item_it_points_at() {
        // Literals, not `crate::commands::capture_open_log::{ID, KEY_SOURCE_FILE}`:
        // `tests/l11_commands.rs` and `tests/l16_arg_entry.rs` compile this file
        // through `#[path]` into a binary that has no `commands` module, so the
        // test must not reach across the crate. The constants are the same
        // strings; if either is renamed, `manifest_title` fails loudly below.
        let id = "capture-open-log";
        let key = "cmd.open_log.source_file";
        let en_title = manifest_title(id);
        let zh_title = localized_title(&en_title);
        let en = t_in("en", key);
        let zh = t_in("zh-CN", key);
        assert!(
            en.contains(&en_title),
            "the English refusal must name the menu item `{en_title}`: {en}"
        );
        assert!(
            zh.contains(&zh_title),
            "the Chinese refusal must name the menu item 「{zh_title}」: {zh}"
        );
        // The stale path, spelled out so a well-meaning edit cannot bring it
        // back: neither language may point at a menu that does not exist.
        for stale in ["Capture ›", "捕捉 ›"] {
            assert!(
                !en.contains(stale),
                "stale menu path `{stale}` is back: {en}"
            );
            assert!(
                !zh.contains(stale),
                "stale menu path `{stale}` is back: {zh}"
            );
        }
    }

    /// The panel's empty-state hint tells the reader to click a button; the
    /// button has to be one the toolbar actually has (`Start capture` /
    /// 「开始捕获」), not a name nobody can find.
    #[test]
    fn the_empty_state_hint_names_a_button_the_toolbar_has() {
        let button = "view.logs.button.capture_start";
        let en_button = t_in("en", button);
        let zh_button = t_in("zh-CN", button);
        let en = t_in("en", "view.logs.empty.hint");
        let zh = t_in("zh-CN", "view.logs.empty.hint");
        assert!(
            en.contains(&en_button),
            "the hint must name the toolbar button `{en_button}`: {en}"
        );
        assert!(
            zh.contains(&zh_button),
            "the hint must name the toolbar button 「{zh_button}」: {zh}"
        );
    }

    #[test]
    fn every_generator_key_has_both_translations() {
        // The SQL → Java page prints the generator's message key verbatim, so a
        // key with no table entry reads as `gen.java.entity_required` in the UI
        // (seen in the live IDE before these entries existed).
        let source = include_str!("core/gen/java.rs");
        let mut checked = 0;
        for (index, _) in source.match_indices("\"gen.") {
            let rest = &source[index + 1..];
            let Some(end) = rest.find('"') else { continue };
            let key = &rest[..end];
            assert_ne!(t_in("en", key), key, "missing English text for {key}");
            assert_ne!(t_in("zh-CN", key), key, "missing Chinese text for {key}");
            checked += 1;
        }
        assert!(
            checked > 20,
            "the scan found only {checked} keys — did `core/gen/java.rs` move?"
        );
    }

    /// Every `.rs` file under `dir`, recursively.
    fn core_sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("the source directory is readable") {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                core_sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    /// The string of every `pub const KEY_*: &str = "…";` in `source`.
    ///
    /// Values that are not dotted keys are dropped: the constant is also
    /// *described* in doc comments (`pub const KEY_*: &str = "…"`), and an
    /// unfiltered read would take that placeholder as a key.
    fn declared_key_constants(source: &str) -> Vec<&str> {
        let mut keys = Vec::new();
        for (index, _) in source.match_indices("pub const KEY_") {
            let rest = &source[index..];
            let Some(eq) = rest.find("= \"") else {
                continue;
            };
            let after = &rest[eq + 3..];
            let Some(end) = after.find('"') else {
                continue;
            };
            let value = &after[..end];
            if looks_dotted(value) {
                keys.push(value);
            }
        }
        keys
    }

    #[test]
    fn every_core_message_key_constant_has_text() {
        // The reconciliation the live IDE needed (T-D305 §2): `core/xml/*` had
        // four note keys and none of them was translated, so the preview pane
        // printed `xml.foreach.null_collection` verbatim. Scanning the
        // constants instead of a hand-kept list means a new `KEY_*` cannot ship
        // untranslated again.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/core");
        let mut files = Vec::new();
        core_sources(&root, &mut files);
        let mut checked = 0;
        for path in &files {
            let source = std::fs::read_to_string(path).expect("core source is readable");
            for key in declared_key_constants(&source) {
                assert!(
                    known_keys().any(|known| known == key),
                    "{}: {key} missing from the i18n table",
                    path.display()
                );
                assert_ne!(t_in("en", key), key, "English text missing for {key}");
                assert_ne!(t_in("zh-CN", key), key, "Chinese text missing for {key}");
                checked += 1;
            }
        }
        assert!(
            checked >= 30,
            "the scan found only {checked} KEY_* constants — did `src/core` move?"
        );
    }

    /// The key prefixes that can reach a reader. The scan below is limited to
    /// dotted literals starting with one of these: `settings.rs` and the
    /// fixtures are full of dotted strings that are setting keys, column names
    /// or Java method paths, and widening the sweep to all of them would drown
    /// the reconciliation in exclusions. A new prefix has to be added here,
    /// which is the review step that keeps it from shipping raw.
    ///
    /// Prefixes are matched on whole segments, so `engine.download` covers
    /// `engine.download.failed` but not the setting `engine.downloadUrl`. That
    /// is deliberate for the engine family: `engine.autoDownload` and the other
    /// seven `engine.*` setting keys, plus the wire codes `engine.failed` /
    /// `engine.timeout` / `engine.ok`, are not message keys and are left out by
    /// name rather than listed in the exclusion table.
    const KEY_PREFIXES: &[&str] = &[
        "capture",
        "cmd",
        "crud.file",
        "db.schema",
        "perf",
        "render_log",
        "render_xml",
        "view",
        "wrapper",
        "xml",
        "gen",
        "log.parse",
        "mcp.error",
        "explain.error",
        "explain.reject",
        "engine.crashed",
        "engine.download",
        "engine.explain",
        "engine.handshake",
        "engine.program",
        // The whole key, not the `engine.java` family: `engine.javaPath` is a
        // setting key (settings.rs) and would otherwise be swept in as a message
        // key that has no text.
        "engine.java.unsupportedVersion",
        "engine.sha256",
        "engine.spawn",
        "engine.version",
        "mapper",
        "diag",
    ];

    /// Dotted literals that look like a key but are not one, with the reason.
    ///
    /// Kept short on purpose: every entry is a place where the reader could
    /// expect text and will not get it. Six are settings, three are Java or
    /// console fixture substrings that tests search for, one is a test-only
    /// message key, and two are diagnostic codes (the diagnostic carries its
    /// own English `message` next to the code). The five `gen.java.*` settings
    /// are counted by [`SETTING_KEY_EXCLUSIONS`] so the one-off budget stays at
    /// eight.
    const NOT_I18N_KEYS: &[(&str, &str)] = &[
        (
            "capture.port",
            "setting key (settings.rs SettingDef), read by the capture bridge; never localised",
        ),
        (
            "capture.start",
            "test assertion: the Output must mention one of the two capture families",
        ),
        (
            "capture.auto.suppressed",
            "`host::storage` key: the persistent stop marker, never localised",
        ),
        (
            "capture.ws",
            "test assertion: same `contains` check as capture.start",
        ),
        (
            "wrapper.eq",
            "Java source fixture, used as a `find()` anchor in a preview_sql test",
        ),
        (
            "wrapper.orderByDesc",
            "Java source fixture, used as a `find()` anchor in an analyze test",
        ),
        (
            "gen.test",
            "test-only message key, passed to `GenError::unresolved` by a unit test",
        ),
        (
            "diag.quote_style",
            "diagnostic code; the Diagnostic carries its own English `message`",
        ),
        (
            "diag.unknown_column",
            "diagnostic code; the Diagnostic carries its own English `message`",
        ),
        // The five `gen.java.*` keys of the table-node file generator (lane
        // `lane/table-crud`). They are `SettingDef.key`s in `settings.rs`, and
        // the `gen` prefix above catches them because the generator's message
        // keys share that family. A setting key never goes through `t()`: the
        // settings page renders the manifest row's own title and description.
        (
            "gen.java.package",
            "setting key (settings.rs SettingDef); the page's title/description is the text",
        ),
        (
            "gen.java.entityDir",
            "setting key (settings.rs SettingDef); the page's title/description is the text",
        ),
        (
            "gen.java.mapperDir",
            "setting key (settings.rs SettingDef); the page's title/description is the text",
        ),
        (
            "gen.java.mapperXmlDir",
            "setting key (settings.rs SettingDef); the page's title/description is the text",
        ),
        (
            "gen.java.tablePrefix",
            "setting key (settings.rs SettingDef); the page's title/description is the text",
        ),
    ];

    /// How many of [`NOT_I18N_KEYS`] are setting keys rather than one-off
    /// strings: the five `gen.java.*` rows added with the file generator. The
    /// cap below counts them separately so the "one-off string" budget the table
    /// was built to police stays at eight.
    const SETTING_KEY_EXCLUSIONS: usize = 5;

    /// String-literal contents in `source`, with comments, raw strings and
    /// char literals skipped.
    ///
    /// A real lexer rather than a quote split: the sources contain char
    /// literals (`c == '"'`), raw strings (`r#"…"#`) and escaped quotes, and
    /// misreading any of them would shift every literal after it.
    fn string_literals(source: &str) -> Vec<&str> {
        let bytes = source.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
                i = source[i..]
                    .find('\n')
                    .map_or(bytes.len(), |offset| i + offset);
                continue;
            }
            if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                let mut depth = 1;
                i += 2;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            if let Some((start, hashes)) = raw_string_head(bytes, i) {
                let mut end = start;
                loop {
                    let Some(offset) = source[end..].find('"') else {
                        end = bytes.len();
                        break;
                    };
                    end += offset;
                    let tail = &bytes[(end + 1).min(bytes.len())..];
                    if tail.len() >= hashes && tail[..hashes].iter().all(|byte| *byte == b'#') {
                        break;
                    }
                    end += 1;
                }
                out.push(&source[start..end]);
                i = (end + 1 + hashes).min(bytes.len());
                continue;
            }
            if bytes[i] == b'"' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                out.push(&source[start..end.min(bytes.len())]);
                i = (end + 1).min(bytes.len());
                continue;
            }
            if bytes[i] == b'\'' {
                // A char literal (`'"'`, `'\''`) or a lifetime.
                let close = if bytes.get(i + 1) == Some(&b'\\') {
                    Some(i + 3)
                } else if bytes.get(i + 2) == Some(&b'\'') {
                    Some(i + 2)
                } else {
                    None
                };
                i = match close {
                    Some(end) if bytes.get(end) == Some(&b'\'') => end + 1,
                    _ => i + 1,
                };
                continue;
            }
            i += 1;
        }
        out
    }

    /// `(index of the opening quote, number of `#`)` when `start` begins a raw
    /// string (`r"…"`, `r#"…"#`, `br#"…"#`).
    fn raw_string_head(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
        let mut i = start;
        if bytes.get(i) == Some(&b'b') {
            i += 1;
        }
        if bytes.get(i) != Some(&b'r') {
            return None;
        }
        i += 1;
        let mut hashes = 0;
        while bytes.get(i) == Some(&b'#') {
            hashes += 1;
            i += 1;
        }
        (bytes.get(i) == Some(&b'"')).then_some((i + 1, hashes))
    }

    /// The key a literal carries: the whole literal (`"perf.select_star"`) or
    /// the bracketed one in a formatted line (`"… [capture.ws.give_up]"`).
    fn key_literal(text: &str) -> Option<&str> {
        if is_key_family(text) {
            return Some(text);
        }
        let open = text.find('[')?;
        let rest = &text[open + 1..];
        let close = rest.find(']')?;
        let inner = &rest[..close];
        is_key_family(inner).then_some(inner)
    }

    /// `prefix.segment(.segment)*` with a prefix from [`KEY_PREFIXES`]. A
    /// literal equal to the prefix is accepted too (`engine.crashed` is a key
    /// whose last segment is part of the prefix).
    fn is_key_family(text: &str) -> bool {
        looks_dotted(text)
            && KEY_PREFIXES.iter().any(|prefix| {
                text.strip_prefix(prefix)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
    }

    /// `segment(.segment)+`, every segment ASCII alphanumeric or `_`.
    fn looks_dotted(text: &str) -> bool {
        let mut segments = text.split('.');
        let Some(first) = segments.next() else {
            return false;
        };
        if first.is_empty()
            || !first
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return false;
        }
        let mut dotted = 0;
        for segment in segments {
            if segment.is_empty()
                || !segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return false;
            }
            dotted += 1;
        }
        dotted > 0
    }

    #[test]
    fn every_key_literal_that_reaches_a_reader_has_text() {
        // T-D306 §4: T-D305's test only read `pub const KEY_*` under
        // `src/core`. A key written straight into `t("…")`,
        // `message_key: "…"` or a helper argument (`finding("id", "perf.x")`)
        // escaped it, so the 32 `perf.*` rule ids and the capture/command keys
        // still reached readers as raw keys.
        for (key, why) in NOT_I18N_KEYS {
            assert!(
                !known_keys().any(|known| known == *key),
                "{key} is excluded ({why}) and also has a table entry"
            );
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        core_sources(&root, &mut files);
        let mut checked: usize = 0;
        let mut excluded_seen = vec![false; NOT_I18N_KEYS.len()];
        for path in &files {
            let source = std::fs::read_to_string(path).expect("source is readable");
            // This module's own test code holds the prefix vocabulary below,
            // and a prefix like `log.parse` would read back as a key. Test code
            // is not shipped text; the fixtures in other modules stay visible
            // on purpose, because NOT_I18N_KEYS exists to record them.
            let source = if path.file_name().is_some_and(|name| name == "i18n.rs") {
                source
                    .split("#[cfg(test)]")
                    .next()
                    .unwrap_or(&source)
                    .to_string()
            } else {
                source
            };
            let literals = string_literals(&source);
            for key in declared_key_constants(&source) {
                checked += 1;
                assert!(
                    known_keys().any(|known| known == key),
                    "{}: {key} is returned as a message key but has no text",
                    path.display()
                );
                assert_ne!(t_in("en", key), key, "English text missing for {key}");
                assert_ne!(t_in("zh-CN", key), key, "Chinese text missing for {key}");
            }
            for literal in literals {
                let Some(key) = key_literal(literal) else {
                    continue;
                };
                checked += 1;
                if let Some(index) = NOT_I18N_KEYS.iter().position(|(skip, _)| *skip == key) {
                    excluded_seen[index] = true;
                    continue;
                }
                assert!(
                    known_keys().any(|known| known == key),
                    "{}: `{key}` reaches a reader as a message key but has no text",
                    path.display()
                );
                assert_ne!(t_in("en", key), key, "English text missing for {key}");
                assert_ne!(t_in("zh-CN", key), key, "Chinese text missing for {key}");
            }
        }
        for (index, (key, why)) in NOT_I18N_KEYS.iter().enumerate() {
            assert!(
                excluded_seen[index],
                "NOT_I18N_KEYS still lists {key} ({why}) but no source literal uses it"
            );
        }
        assert!(
            checked >= 1300,
            "the scan found only {checked} key literals — did the source layout change?"
        );
        assert!(
            NOT_I18N_KEYS.len() <= 9 + SETTING_KEY_EXCLUSIONS,
            "the exclusion table grew to {} entries; that size means key-like strings are \
             being written where the table cannot see them",
            NOT_I18N_KEYS.len()
        );
    }

    #[test]
    fn unknown_keys_fall_through_as_the_key_itself() {
        assert_eq!(t_in("en", "no.such.key"), "no.such.key");
        assert_eq!(t_in("zh", "no.such.key"), "no.such.key");
    }

    #[test]
    fn the_locale_decides_the_language() {
        assert_eq!(t_in("en", "view.logs.button.pause"), "Pause");
        assert_eq!(t_in("zh-CN", "view.logs.button.pause"), "暂停");
        assert_eq!(t_in("zh-TW", "view.logs.button.pause"), "暂停");
        assert_eq!(t_in("fr", "view.logs.button.pause"), "Pause");
    }

    #[test]
    fn keys_are_unique_and_the_host_locale_is_read() {
        let mut seen = std::collections::BTreeSet::new();
        for key in known_keys() {
            assert!(seen.insert(key), "duplicate key {key}");
        }

        let host = MockHost::install();
        // Any key with two distinct texts will do; `view.logs.button.pause` is
        // one the log panel's toolbar reads (the table header keys this used to
        // name were dead and were removed with the rest of lane R-E's cleanup).
        host.set_locale("zh-CN");
        assert_eq!(t("view.logs.button.pause"), "暂停");
        host.set_locale("en");
        assert_eq!(t("view.logs.button.pause"), "Pause");
    }

    #[test]
    fn every_core_log_message_key_has_text() {
        use crate::core::log::message_keys as keys;
        let log_keys = [
            keys::ENTRY_PARAMS_MISSING,
            keys::ENTRY_PARAMS_UNUSED,
            keys::ENTRY_SQL_TRUNCATED,
            keys::ENTRY_MULTILINE_UNCLOSED,
            keys::ENTRY_RAW_PRESERVED,
            keys::ENTRY_SQL_MISSING,
            keys::UNPARSED_ORPHAN_PARAMETERS,
            keys::UNPARSED_ORPHAN_PREPARING,
            keys::UNPARSED_UNRECOGNIZED_SQL,
            keys::UNPARSED_SQL_TOO_LONG,
        ];
        assert_eq!(log_keys.len(), 10, "lane L4 defines ten log keys");
        for key in log_keys {
            assert!(
                known_keys().any(|known| known == key),
                "{key} missing from the i18n table"
            );
            assert_ne!(t_in("en", key), key, "English text missing for {key}");
            assert_ne!(t_in("zh", key), key, "Chinese text missing for {key}");
        }
    }

    #[test]
    fn every_lane_l2_parameter_key_is_covered() {
        let param_keys = [
            "params.missing_positional",
            "params.missing_named",
            "params.unknown_type",
            "params.unknown_date",
            "params.boolean_literal_unsupported",
            "params.date_quoted_fallback",
            "params.bytes_invalid",
        ];
        assert_eq!(param_keys.len(), 7, "lane L2 defines seven params keys");
        for key in param_keys {
            assert!(
                known_keys().any(|known| known == key),
                "{key} missing from the i18n table"
            );
            assert_ne!(t_in("en", key), key, "English text missing for {key}");
            assert_ne!(t_in("zh", key), key, "Chinese text missing for {key}");
        }
    }
}
