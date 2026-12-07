//! "Is this text a source file, not a log?" — the one judgement the parser
//! consumers share.
//!
//! The parser reads whatever text it is handed and reports the statements it
//! believes it found. That is right for a console dump and wrong for the files
//! beside it: a `.java` opened as a log used to be "parsed" into one statement
//! per Javadoc block (nineteen of them for a demo service impl), and those
//! entries were then saved into "SQL history" as if they were SQL. The parser
//! defect that produced them is fixed (`core::log::hibernate`), but a source
//! file is still not a log, so the place that accepts a text says so **before**
//! parsing:
//!
//! - `capture-open-log` refuses to load it (the command says why, and the
//!   buffer and the history stay untouched — so no source text ever becomes a
//!   snapshot).
//!
//! The history read side no longer needs this judgement: a snapshot carries the
//! rendered statements, and a stored value without statements is not history in
//! either the panel or `sqlv_history_search(source=storage)`.
//!
//! The judgement is deliberately conservative — a shaped signature, not a
//! heuristic guess — because the cost of a false positive is refusing a real
//! log. It needs **all** of:
//!
//! - a type declaration at the start of a line (`class`/`interface`/`enum`/
//!   `record`/`@interface`, after any modifiers), and
//! - a `package …;` declaration **or** at least two `import …;` lines.
//!
//! A log line is prefixed by its logger (`2026-12-05 10:00:00.100 DEBUG 4242
//! --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : …`), so it does not
//! start with `package`/`import`/`class`; and a bare console dump of SQL starts
//! with a statement keyword. Nothing here parses the file — it is one scan over
//! the first [`SCAN_LINES`] lines, so the history listing can call it for every
//! snapshot.

/// How many leading lines the signature scan reads. A Java file declares its
/// package, its imports and its type in the head of the file; a log that grows
/// past this never had the signature in the first place.
const SCAN_LINES: usize = 200;

/// Modifiers that may sit in front of a type declaration, in any order.
const TYPE_MODIFIERS: &[&str] = &[
    "public",
    "protected",
    "private",
    "static",
    "final",
    "abstract",
    "sealed",
    "non-sealed",
    "strictfp",
    "default",
];

/// True when `text` carries a source file's signature (`package`/`import` lines
/// plus a type declaration), i.e. it is not a console log.
pub fn looks_like_source_text(text: &str) -> bool {
    let mut has_package = false;
    let mut imports = 0usize;
    let mut type_decls = 0usize;
    for line in text.lines().take(SCAN_LINES) {
        let line = line.trim();
        if line.starts_with("package ") && line.ends_with(';') {
            has_package = true;
        } else if line.starts_with("import ") && line.ends_with(';') {
            imports += 1;
        } else if declares_a_type(line) {
            type_decls += 1;
        }
        // The decision cannot change any more once a type is known: stop early
        // so a large file costs only its head.
        if type_decls > 0 && (has_package || imports >= 2) {
            return true;
        }
    }
    false
}

/// The extensions a source/config file carries. Everything else is loaded as a
/// log: exported consoles have no settled suffix (`app.log`, `catalina.out`,
/// `console.log.1`, `boot`), so a whitelist would refuse real logs while this
/// list only has to name the files that are certainly not one.
///
/// `.sql` is deliberately **absent**: a saved statement file is a legitimate
/// thing to load, and the parser reads its bare statements on purpose.
pub const SOURCE_EXTENSIONS: &[&str] = &[
    "java",
    "kt",
    "kts",
    "groovy",
    "scala",
    "xml",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "vue",
    "html",
    "htm",
    "css",
    "scss",
    "less",
    "md",
    "yml",
    "yaml",
    "toml",
    "properties",
    "gradle",
    "rs",
    "go",
    "py",
    "rb",
    "php",
    "cs",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
];

/// The lower-cased extension of `path`, when it has one.
pub fn extension_of(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        // `.log` as a whole name, or a trailing dot: not an extension.
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// True when `path` names a source or config file by its extension.
pub fn has_source_extension(path: &str) -> bool {
    extension_of(path).is_some_and(|ext| SOURCE_EXTENSIONS.contains(&ext.as_str()))
}

/// Why `text` read from `path` is a source file rather than the data a command
/// accepts, or `None` when it may be read as one.
///
/// Two independent answers, cheapest first: the name (`UserServiceImpl.java`)
/// and the text (a source file copied to `console.log`, which no suffix can
/// tell apart from a log). The reason is what the Output tab prints, so it
/// names the tell that fired instead of restating the refusal.
///
/// This is the gate every command that accepts a *file* runs before it believes
/// the contents: `capture-open-log` and `render-log` read logs, and
/// `open-workbench` fills the SQL input box — none of them should take source
/// text. The refusal sentence itself belongs to the calling command (its key),
/// because what the user should do instead differs per command.
pub fn source_tell(path: &str, text: &str) -> Option<String> {
    if has_source_extension(path) {
        return Some(format!("{path}: source file extension"));
    }
    source_signature_tell(path, text)
}

/// [`source_tell`] without the name half: only the text is judged.
///
/// For the commands that legitimately accept *some* source extensions —
/// `check-sql` / `perf-advice` declare `.xml` (a mapper) as an input — where a
/// suffix test would refuse a file the menu was told to offer. The signature
/// still catches the case that matters: Java text handed over as SQL, whatever
/// the file is called.
pub fn source_signature_tell(path: &str, text: &str) -> Option<String> {
    if looks_like_source_text(text) {
        return Some(format!(
            "{path}: source signature (`package`/`import` lines plus a type declaration)"
        ));
    }
    None
}

/// A type declaration at the start of a line: modifiers, then
/// `class`/`interface`/`enum`/`record`/`@interface` and a name.
fn declares_a_type(line: &str) -> bool {
    let mut rest = line.trim_start();
    loop {
        let Some((head, tail)) = rest.split_once(char::is_whitespace) else {
            return false;
        };
        match TYPE_MODIFIERS.iter().find(|modifier| **modifier == head) {
            Some(_) => rest = tail.trim_start(),
            None => break,
        }
    }
    let Some((keyword, after)) = rest.split_once(char::is_whitespace) else {
        return false;
    };
    let keyword = keyword.trim_end_matches(['{', '(']);
    if !matches!(
        keyword,
        "class" | "interface" | "enum" | "record" | "@interface"
    ) {
        return false;
    }
    // A name follows, and the declaration does not end on the keyword alone.
    after
        .trim_start()
        .chars()
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_' || first == '$')
}

/// The shape of the file that started this lane (`UserServiceImpl.java`,
/// trimmed to its head and two methods): package, imports, a Javadoc'd service
/// class, `@Override` methods with Wrapper chains. This is the structure the old
/// parser turned into nineteen "SQL" entries, so the three test modules that pin
/// the refusal share the one fixture.
#[cfg(test)]
pub(crate) const SERVICE_IMPL_FIXTURE: &str = "\
package cn.song.mybatisplusdemo.service.impl;

import cn.song.mybatisplusdemo.entity.User;
import cn.song.mybatisplusdemo.mapper.UserMapper;
import com.baomidou.mybatisplus.core.conditions.query.LambdaQueryWrapper;

/**
 * 用户表(User)服务实现类
 */
@Service(\"userService\")
public class UserServiceImpl extends ServiceImpl<UserMapper, User> implements UserService {

    /**
     * LambdaQueryWrapper 组合条件查询
     */
    @Override
    public List<User> listByLambdaQuery(User query) {
        LambdaQueryWrapper<User> queryWrapper = new LambdaQueryWrapper<>();
        queryWrapper.eq(StringUtils.hasText(query.getUsername()), User::getUsername, query.getUsername());
        return list(queryWrapper);
    }
}
";

#[cfg(test)]
mod tests {
    use super::*;

    /// A MyBatis console dump: the same project, the thing that *is* a log.
    const MYBATIS_LOG: &str = "\
2026-12-05 10:00:00.100 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==>  Preparing: SELECT id, username FROM user WHERE id = ?
2026-12-05 10:00:00.105 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : ==> Parameters: 1(Integer)
2026-12-05 10:00:00.110 DEBUG 4242 --- [nio-8080-exec-1] c.s.m.m.UserMapper.selectById : <==      Total: 1
";

    #[test]
    fn a_java_service_impl_is_source_not_a_log() {
        assert!(looks_like_source_text(SERVICE_IMPL_FIXTURE));
    }

    #[test]
    fn real_console_logs_are_not_source() {
        assert!(!looks_like_source_text(MYBATIS_LOG));
        assert!(!looks_like_source_text(
            "Preparing: SELECT 1 FROM dual\nParameters: \n"
        ));
        assert!(!looks_like_source_text(
            "Hibernate: select * from users\nbinding parameter [1] as [BIGINT] - [42]\n"
        ));
        assert!(!looks_like_source_text(""));
        // A log line that merely *mentions* the words is still a log line: the
        // signature needs the words at the start of a line.
        assert!(!looks_like_source_text(
            "2026-12-05 10:00:00.100 INFO 4242 --- [main] c.e.Foo : import cn.song.Foo;\n\
             2026-12-05 10:00:00.101 INFO 4242 --- [main] c.e.Foo : public class Foo {\n"
        ));
    }

    #[test]
    fn the_signature_needs_both_a_type_and_its_head() {
        // A type declaration alone is not enough (a stack trace can quote one).
        assert!(!looks_like_source_text("public class Foo {\n"));
        // One import is not enough either.
        assert!(!looks_like_source_text(
            "import java.util.List;\nclass Foo {\n"
        ));
        // package + type is the smallest real Java file.
        assert!(looks_like_source_text(
            "package a.b;\n\nclass Foo {\n    int x;\n}\n"
        ));
        // Two imports + type covers the default-package case.
        assert!(looks_like_source_text(
            "import java.util.List;\nimport java.util.Map;\ninterface Foo {\n}\n"
        ));
    }

    #[test]
    fn modifiers_and_shapes_are_recognized() {
        assert!(looks_like_source_text(
            "package a;\npublic final class Foo<T> extends Bar implements Baz {\n}\n"
        ));
        assert!(looks_like_source_text(
            "package a;\npublic enum Kind {\n    A, B\n}\n"
        ));
        assert!(looks_like_source_text(
            "package a;\npublic record Point(int x, int y) {\n}\n"
        ));
        assert!(looks_like_source_text(
            "package a;\n@interface Marker {\n}\n"
        ));
        // A statement that starts with a keyword is not a declaration.
        assert!(!looks_like_source_text("package a;\nclass;\n"));
        assert!(!looks_like_source_text(
            "package a;\nclassification of rows\n"
        ));
    }

    #[test]
    fn the_scan_is_bounded_to_the_head_of_the_file() {
        // A type declaration after the scan window is not the head of a source
        // file; the file is a log that happens to contain the text.
        let mut text = String::new();
        for _ in 0..SCAN_LINES {
            text.push_str("2026-12-05 10:00:00.100 INFO 4242 --- [main] c.e.Foo : tick\n");
        }
        text.push_str("package a;\nclass Late {\n}\n");
        assert!(!looks_like_source_text(&text));
    }

    #[test]
    fn extensions_name_the_files_that_are_not_logs() {
        assert!(has_source_extension(
            "/project/src/main/java/UserServiceImpl.java"
        ));
        assert!(has_source_extension("C:\\project\\UserMapper.XML"));
        assert!(has_source_extension("docs/README.md"));
        // Real logs keep their own suffixes, including none at all.
        assert!(!has_source_extension("/project/app.log"));
        assert!(!has_source_extension("/project/catalina.out"));
        assert!(!has_source_extension("/project/sql-history-2026-12-05.sql"));
        assert!(!has_source_extension("/project/console.log.1"));
        assert!(!has_source_extension("/project/boot"));
        assert!(!has_source_extension("/project/.log"));
        assert_eq!(extension_of("/project/.log"), None);
        assert_eq!(extension_of("/project/app.LOG"), Some("log".to_string()));
    }
}
