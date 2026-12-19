//! `render-log`: parse a SQL log file and show the first page of statements.
//!
//! The argument is a log path (or `@<path>`) inside the project. Parsing is
//! [`crate::core::log::parse`]; only the first `logs.pageSize` entries (default
//! 200, the value the settings page declares) are formatted, so a 100k-line log
//! stays inside the command budget and the Output cap.

use std::fmt::Write as _;
use std::time::Instant;

use openidea_plugin::{Error, Invocation};

use crate::commands::common::{self, CliError};
use crate::core::log::source_file;
use crate::core::log::{EntryClass, parse};

/// Matches `[[contributes.commands]] id` in `plugin.toml`.
pub const ID: &str = "render-log";

/// What the command accepts as `arg`.
pub const USAGE: &str = "<log path> | @<log path>";

/// The setting the size assertions below pin; the lib build reads it through
/// `settings::page_size()`, so this stays test-only to keep it from reading as
/// dead code.
#[cfg(test)]
pub const PAGE_SIZE_SETTING: &str = "logs.pageSize";

pub const KEY_NO_ENTRIES: &str = "render_log.no_entries";
pub const KEY_PAGE_LIMITED: &str = "render_log.page_limited";
/// The refusal of a source file (its sentence lives in the key's translation,
/// hence [`common::fail_translated`]).
pub const KEY_SOURCE_FILE: &str = "render_log.source_file";

/// Dispatch entry.
///
/// The argument falls back to the project-tree selection
/// ([`common::arg_or_selected`]), so the early "no argument" return would skip
/// the very case that made this command fail on a right-clicked file.
pub fn run(ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
    match render(ctx, arg) {
        Ok(text) => {
            common::emit_showing(&text)?;
            Ok(None)
        }
        // A source file is refused in the user's language, the way
        // `capture-open-log` does it: the box carries the sentence, the path and
        // what was detected stay in Output. No permission is involved, so this
        // is not `fail_localized`'s permission-shaped box.
        Err(err) if err.key == KEY_SOURCE_FILE => common::fail_translated(err),
        Err(err) => common::fail(err),
    }
}

fn render(ctx: &Invocation, arg: Option<&str>) -> Result<String, CliError> {
    let arg = common::arg_or_selected(ctx, arg, USAGE)?;
    let path = arg.strip_prefix('@').unwrap_or(&arg).trim();
    if path.is_empty() {
        return Err(CliError::new(common::KEY_EMPTY_ARG, "no log file path"));
    }
    let text = common::read_file(ctx, path)?;
    // A source file is not a log. Without this the parser read `UserServiceImpl
    // .java` as a log and the command answered `entries: 0` — a report that
    // looks like a successful read of a log with no SQL in it. The judgement is
    // the shared one (`source_file`), and it reads the *content* too, so a
    // source file saved as `console.log` is refused as well.
    if let Some(reason) = source_file::source_tell(path, &text) {
        return Err(CliError::new(KEY_SOURCE_FILE, reason));
    }
    let started = Instant::now();
    let options = crate::settings::log_parse_options();
    let analysis = parse(&text, &options);
    let page_size = page_size();
    let shown = analysis.entries.len().min(page_size);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- render-log: {path} (entries: {}, unparsed: {}, showing: {shown}, {} ms)",
        analysis.entries.len(),
        analysis.unparsed_lines.len(),
        started.elapsed().as_millis()
    );
    if analysis.entries.is_empty() {
        // Same trap as `capture-open-log` (D1 of the 2026-12-05 acceptance): a
        // mis-set `log.prefix` turns a MyBatis console into `entries: 0` with no
        // explanation. One wording, shared with the panel.
        if let Some(notice) = crate::notice::prefix_notice(&text, &options) {
            let _ = writeln!(out, "-- {notice}");
        }
        let _ = writeln!(out, "-- no SQL entries found [{KEY_NO_ENTRIES}]");
        return Ok(out);
    }
    if analysis.entries.len() > shown {
        let _ = writeln!(
            out,
            "-- showing first {shown} of {} [{KEY_PAGE_LIMITED}]",
            analysis.entries.len()
        );
    }
    // N-3 / D-11 (T-对齐原版 W1-2): the settings page promises that `render-log`
    // masks phone numbers, ID numbers and e-mail addresses once a masking
    // switch is on. The switch is read once for the whole file; the statement
    // is masked as it is written, so the parsed entries keep the originals for
    // the counts and the line numbers.
    let mask = crate::settings::mask_enabled();
    for (index, entry) in analysis.entries.iter().take(shown).enumerate() {
        let _ = write!(
            out,
            "#{} line={} time={} duration={} category={}/{} confidence={}",
            index + 1,
            entry.line_no,
            entry
                .timestamp_ms
                .map_or_else(|| "-".to_string(), |ms| ms.to_string()),
            entry
                .duration_ms
                .map_or_else(|| "-".to_string(), |ms| format!("{ms}ms")),
            entry.family.as_str(),
            class_label(entry.class),
            confidence_label(entry.confidence)
        );
        // `<== Updates:` / `<== Total:` counts, printed only when the log
        // family reported one so prefix-less fixtures keep the old header.
        if let Some(rows) = entry.affected_rows {
            let _ = write!(out, " rows_affected={rows}");
        }
        if let Some(rows) = entry.result_rows {
            let _ = write!(out, " result_rows={rows}");
        }
        out.push('\n');
        if entry.sql.is_empty() {
            out.push_str("  <no SQL>");
        } else if mask {
            // Same shape as the unmasked line below: only the sensitive shapes
            // change, never the indentation or the terminator.
            out.push_str(&crate::settings::mask_text(&entry.sql));
        } else {
            out.push_str(&entry.sql);
        }
        out.push('\n');
    }
    Ok(out)
}

/// `logs.pageSize` through [`crate::settings::page_size`] — the same read the
/// panel buffer and the capture bridge use (clamped to 1..=20000).
fn page_size() -> usize {
    crate::settings::page_size()
}

fn class_label(class: EntryClass) -> &'static str {
    match class {
        EntryClass::Select => "select",
        EntryClass::Insert => "insert",
        EntryClass::Update => "update",
        EntryClass::Delete => "delete",
        EntryClass::Ddl => "ddl",
        EntryClass::Other => "other",
        EntryClass::Error => "error",
    }
}

fn confidence_label(confidence: crate::core::log::Confidence) -> &'static str {
    match confidence {
        crate::core::log::Confidence::Exact => "exact",
        crate::core::log::Confidence::Partial => "partial",
        crate::core::log::Confidence::Unresolved => "unresolved",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn text(host: &MockHost) -> String {
        host.output()[common::CHANNEL].clone()
    }

    const LOG: &str = "\
==>  Preparing: SELECT id, name FROM user WHERE id = ? AND status = ?
==> Parameters: 1(Long), active(String)
";

    #[test]
    fn parses_mybatis_preparing_and_parameters() {
        let host = MockHost::install();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = text(&host);
        assert!(text.contains("category=mybatis/select"));
        assert!(text.contains("confidence=exact"));
        assert!(text.contains("SELECT id, name FROM user WHERE id = 1 AND status = 'active'"));
        assert!(text.contains("entries: 1"));
    }

    #[test]
    fn close_rows_give_the_entry_its_duration_and_row_counts() {
        let host = MockHost::install();
        host.add_file(
            "/project/app.log",
            "2026-11-25 21:00:01.001 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.Mapper.selectById : ==>  Preparing: SELECT id FROM users WHERE id = ?\n\
             2026-11-25 21:00:01.002 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.Mapper.selectById : ==> Parameters: 42(Long)\n\
             2026-11-25 21:00:01.006 DEBUG 4242 --- [nio-8080-exec-1] c.e.m.Mapper.selectById : <==      Total: 1\n\
             2026-11-25 21:00:02.700 DEBUG 4242 --- [nio-8080-exec-2] c.e.m.Mapper.updateStatus : ==>  Preparing: UPDATE orders SET status = ? WHERE id = ?\n\
             2026-11-25 21:00:02.701 DEBUG 4242 --- [nio-8080-exec-2] c.e.m.Mapper.updateStatus : ==> Parameters: SHIPPED(String), 42(Long)\n\
             2026-11-25 21:00:02.980 DEBUG 4242 --- [nio-8080-exec-2] c.e.m.Mapper.updateStatus : <==    Updates: 3\n",
        );
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = text(&host);
        assert!(text.contains("duration=5ms"));
        assert!(text.contains("result_rows=1"));
        assert!(text.contains("duration=280ms"));
        assert!(text.contains("rows_affected=3"));
        assert!(!text.contains("duration=-"));
    }

    /// P22: a right-clicked log file arrives as the selection, so the command
    /// renders it without a typed path.
    #[test]
    fn a_right_clicked_file_is_rendered_through_the_selection() {
        let host = MockHost::install();
        host.add_file("/project/app.log", LOG);
        host.select_paths(&["/project/app.log"]);
        run(&host.invocation(), None).unwrap();
        let text = text(&host);
        assert!(text.contains("-- render-log: /project/app.log"), "{text}");
        assert!(text.contains("entries: 1"), "{text}");
    }

    #[test]
    fn a_missing_value_without_a_selection_is_reported() {
        let host = MockHost::install();
        let err = run(&host.invocation(), None).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_NO_ARG_SELECTION)),
            "{err:?}"
        );
    }

    #[test]
    fn accepts_the_at_path_form() {
        let host = MockHost::install();
        host.add_file("/project/app.log", LOG);
        run(&host.invocation(), Some("@/project/app.log")).unwrap();
        assert!(text(&host).contains("-- render-log: /project/app.log"));
    }

    #[test]
    fn page_size_comes_from_the_setting() {
        let host = MockHost::install();
        host.set_setting(PAGE_SIZE_SETTING, "1");
        host.add_file(
            "/project/app.log",
            "Preparing: DELETE FROM a WHERE id = 1\nPreparing: DELETE FROM b WHERE id = 2\n",
        );
        run(&host.invocation(), Some("/project/app.log")).unwrap();
        let text = text(&host);
        assert!(text.contains(&format!("[{KEY_PAGE_LIMITED}]")));
        assert!(text.contains("DELETE FROM a"));
        assert!(!text.contains("DELETE FROM b"));
    }

    /// The three readers of `logs.pageSize` (this command, the capture bridge
    /// and the panel buffer) all go through `settings::page_size`, so one
    /// stored value yields one answer — here the schema's 20000 maximum.
    ///
    /// The bridge and the panel assert their own halves from the lib
    /// (`capture::bridge::tests::the_panel_page_size_is_the_one_shared_read`,
    /// `views::log_panel::tests::the_buffer_cap_is_the_shared_page_size`): this
    /// binary compiles a subset of the crate through `#[path]` and has no
    /// `crate::capture` to call.
    #[test]
    fn the_page_size_is_the_one_shared_read() {
        let host = MockHost::install();
        host.set_setting(PAGE_SIZE_SETTING, "20000");
        assert_eq!(page_size(), 20000, "render-log");
        assert_eq!(crate::settings::page_size(), 20000, "the shared accessor");
    }

    #[test]
    fn a_file_without_sql_entries_says_so() {
        let host = MockHost::install();
        host.add_file("/project/empty.log", "nothing to see here\n");
        run(&host.invocation(), Some("/project/empty.log")).unwrap();
        assert!(text(&host).contains(KEY_NO_ENTRIES));
    }

    /// A log whose statements carry one sensitive shape each — a mainland
    /// mobile number, an 18-digit ID number and an e-mail address — plus an
    /// ordinary literal that must survive masking untouched.
    const SENSITIVE_LOG: &str = "\
==>  Preparing: SELECT id FROM user WHERE phone = ? OR id_no = ? OR email = ? OR age = ?
==> Parameters: 13812345678(String), 11010519900307123X(String), zhang.san@corp.example.com(String), 42(Integer)
";

    /// The three original values, as the parser renders them.
    const SENSITIVE_ORIGINALS: [&str; 3] = [
        "13812345678",
        "11010519900307123X",
        "zhang.san@corp.example.com",
    ];

    /// N-3 / D-11 (T-对齐原版 W1-2): the settings page promises that
    /// `render-log` masks phone numbers, ID numbers and e-mail addresses once a
    /// masking switch is on. This is that promise, in both directions.
    #[test]
    fn render_log_masks_the_sensitive_shapes_only_while_a_masking_switch_is_on() {
        let host = MockHost::install();
        host.add_file("/project/sensitive.log", SENSITIVE_LOG);

        // Off (the default): the original values are rendered as before.
        run(&host.invocation(), Some("/project/sensitive.log")).unwrap();
        let plain = text(&host);
        for original in SENSITIVE_ORIGINALS {
            assert!(
                plain.contains(original),
                "off must show {original}: {plain}"
            );
        }
        assert!(!plain.contains("***"), "off must not mask: {plain}");

        // Each of the three keys that make one masking switch turns it on.
        for key in ["mcp.mask", "log.desensitize", "log.displayMask"] {
            host.set_setting(key, "true");
            run(&host.invocation(), Some("/project/sensitive.log")).unwrap();
            let masked = text(&host);
            for original in SENSITIVE_ORIGINALS {
                assert!(
                    !masked.contains(original),
                    "{key} on must mask {original}: {masked}"
                );
            }
            assert_eq!(
                masked.matches("***").count(),
                3,
                "exactly the three sensitive values are masked: {masked}"
            );
            // Everything that is not a sensitive shape is unchanged: the
            // statement still names its columns, the ordinary literal keeps its
            // value, and the row count and line numbers are the same. The
            // literals keep the quotes the restored statement gives them.
            assert!(
                masked.contains("phone = '***' OR id_no = '***' OR email = '***' OR age = 42"),
                "{masked}"
            );
            assert!(masked.contains("entries: 1"), "{masked}");
            host.set_setting(key, "false");
        }

        // And off again: the original values come straight back — the entries
        // were never rewritten, only the line that was written out.
        run(&host.invocation(), Some("/project/sensitive.log")).unwrap();
        let again = text(&host);
        for original in SENSITIVE_ORIGINALS {
            assert!(
                again.contains(original),
                "off again must show {original}: {again}"
            );
        }
    }

    #[test]
    fn a_missing_file_is_an_error_with_a_key() {
        let host = MockHost::install();
        let err = run(&host.invocation(), Some("/project/nope.log")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(common::KEY_FILE_UNREADABLE))
        );
        assert!(text(&host).contains(common::KEY_FILE_UNREADABLE));
    }

    /// `statements` MyBatis statement pairs — 2 × `statements` log lines, the
    /// shape the per-line parser is measured on.
    fn generated_log(statements: usize) -> String {
        let mut log = String::with_capacity(statements * 96);
        for index in 0..statements {
            let _ = writeln!(log, "Preparing: DELETE FROM t WHERE id = ?");
            let _ = writeln!(log, "Parameters: {index}(Long)");
        }
        log
    }

    /// 100 000 lines still come back as 50 000 statements, one page of rows.
    #[test]
    fn a_hundred_thousand_line_log_yields_fifty_thousand_entries() {
        let host = MockHost::install();
        host.add_file("/project/big.log", &generated_log(50_000));
        run(&host.invocation(), Some("/project/big.log")).unwrap();
        let text = text(&host);
        assert!(text.contains("entries: 50000"));
        assert_eq!(text.matches("\n#").count(), crate::settings::page_size());
    }

    /// The parser stays linear in the number of lines.
    ///
    /// This used to assert `elapsed < 5 s` — the host's *command* budget, which a
    /// native debug binary cannot honour on a busy machine: with this suite's
    /// panel/XML fixtures running in parallel it tripped in two of three local
    /// full runs, while passing alone in 2.5 s and passing on CI every time. What
    /// the test is really guarding is that the parse does not go quadratic, so it
    /// measures two sizes and compares the ratio: 5× the input may not cost more
    /// than 12× the time (linear ≈ 5×, quadratic ≈ 25×). The ratio is what
    /// survives a loaded machine; the absolute number never did.
    #[test]
    fn the_parse_stays_linear_in_the_number_of_lines() {
        let host = MockHost::install();
        host.add_file("/project/small.log", &generated_log(10_000));
        host.add_file("/project/big.log", &generated_log(50_000));
        // One warm run so the one-off costs (regex compilation, settings) are not
        // charged to whichever size happens to go first.
        run(&host.invocation(), Some("/project/small.log")).unwrap();

        let started = std::time::Instant::now();
        run(&host.invocation(), Some("/project/small.log")).unwrap();
        let small = started.elapsed();
        let started = std::time::Instant::now();
        run(&host.invocation(), Some("/project/big.log")).unwrap();
        let big = started.elapsed();

        // A floor under the divisor: a near-zero `small` would make any ratio
        // pass, and a floor is cheaper than ignoring the reading.
        let ratio = big.as_secs_f64() / small.as_secs_f64().max(0.001);
        assert!(
            ratio < 12.0,
            "5× the lines cost {ratio:.1}× the time ({small:?} → {big:?}): \
             the parse is not linear any more"
        );
    }

    // -----------------------------------------------------------------------
    // A source file is not a log
    // -----------------------------------------------------------------------
    //
    // This command had no such gate at all: a right-clicked `UserServiceImpl
    // .java` came back as `entries: 0, unparsed: 38`, which is shaped exactly
    // like a successful read of a log with no SQL in it.

    #[test]
    fn a_java_source_file_is_refused_by_its_name() {
        let host = MockHost::install();
        host.set_locale("zh-CN");
        host.add_file(
            "/project/UserServiceImpl.java",
            crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
        );
        let err = run(&host.invocation(), Some("/project/UserServiceImpl.java")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_SOURCE_FILE)),
            "{err:?}"
        );
        let out = text(&host);
        assert!(out.contains(KEY_SOURCE_FILE), "{out}");
        assert!(
            out.contains("UserServiceImpl.java: source file extension"),
            "Output names the path and the tell: {out}"
        );
        // The silent success is gone.
        assert!(!out.contains("entries: 0"), "{out}");
        assert!(!out.contains(KEY_NO_ENTRIES), "{out}");
        let boxed = host.notifications().pop().expect("a notification");
        assert_eq!(boxed.title, "命令执行失败", "{boxed:?}");
        assert!(
            boxed
                .body
                .contains("这是一个源码文件，不是导出的控制台日志"),
            "{boxed:?}"
        );
    }

    /// The content half: the same Java saved as `console.log` cannot be told by
    /// its name, and is still refused.
    #[test]
    fn source_text_behind_a_log_name_is_refused() {
        let host = MockHost::install();
        host.add_file(
            "/project/console.log",
            crate::core::log::source_file::SERVICE_IMPL_FIXTURE,
        );
        let err = run(&host.invocation(), Some("/project/console.log")).unwrap_err();
        assert!(
            matches!(err, Error::Failed(ref text) if text.contains(KEY_SOURCE_FILE)),
            "{err:?}"
        );
        assert!(text(&host).contains("console.log: source signature"));
        assert!(!text(&host).contains("entries:"));
    }

    /// The gate must not turn into a whitelist: a real log and a saved `.sql`
    /// keep working, suffix-less logs included.
    #[test]
    fn a_real_log_is_still_rendered() {
        let host = MockHost::install();
        host.add_file(
            "/project/catalina.out",
            "2026-12-05 10:00:00.100 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==>  Preparing: SELECT id, username FROM user WHERE id = ?\n\
             2026-12-05 10:00:00.105 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==> Parameters: 1(Integer)\n",
        );
        run(&host.invocation(), Some("/project/catalina.out")).unwrap();
        assert!(text(&host).contains("entries: 1"), "{}", text(&host));
    }
}
