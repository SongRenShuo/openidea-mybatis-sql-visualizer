//! Restricted OGNL subset for `test` / `bind` / `${...}` (T1-2).
//!
//! Supported grammar (everything else is rejected at parse time — never
//! evaluated as "true" and never panicking):
//!
//! ```text
//! expr   := or
//! or     := and (("or" | "||") and)*
//! and    := not (("and" | "&&") not)*
//! not    := ("not" | "!") not | cmp
//! cmp    := add ( ("=="|"!="|">"|">="|"<"|"<="|"eq"|"neq"|"gt"|"gte"|"lt"|"lte") add
//!                | "in" add | "not" "in" add )?
//! add    := mul (("+" | "-") mul)*
//! mul    := operand (("*" | "/" | "%") operand)*
//! operand:= ("-" | "+") operand | chain
//! chain  := primary ( "." ident ("(" args? ")")? | "[" expr "]" )*
//! args   := expr ("," expr)*
//! primary:= number | string | true | false | null | ident | "(" expr ")" | "{" args? "}"
//! ```
//!
//! Method calls are a fixed whitelist plus the OGNL getter form:
//!
//! | form | array | object (Map) | string | null |
//! | --- | --- | --- | --- | --- |
//! | `.size()` / `.size` | element count | entry count (a real `size` key wins for the property form) | character count | `null` |
//! | `.isEmpty()` | `is_empty()` | `is_empty()` | `is_empty()` | `null` |
//! | `.length()` / `.length` | element count | `length()` errors; the property form returns a real `length` key, else `null` | character count | `null` |
//! | `.contains(x)` | member equality | errors (a Map answers [`containsKey`]) | substring | `null` |
//! | `.containsKey(k)` | errors | key present | errors | `null` |
//! | `.startsWith(x)` / `.endsWith(x)` | errors | errors | prefix / suffix | `null` |
//! | `.toString()` | the JSON text | the JSON text | the string itself | `null` |
//!
//! `.getX()` / `.isX()` are the OGNL property form (`getTitle()` ≡ `title`,
//! `isActive()` ≡ `active`, `getURL()` ≡ `URL` per JavaBeans) and read the same
//! slot the plain property would. The whitelist above wins over the getter
//! form: `isEmpty()` is the collection/string empty check, not the property
//! `empty`.
//!
//! A `null` receiver yields `null` rather than an error, so a chain on a
//! missing map key stays falsy instead of failing the whole statement.
//!
//! A string answers both spellings: upstream OGNL only defines `length()` on
//! `String`, but the character count is unambiguous and the `.size` property
//! was already accepted by this subset, so `.size()` keeps the same answer.
//!
//! `and` / `or` return the deciding **operand**, not a `Boolean` — that is
//! OGNL's `ASTAnd` / `ASTOr` (`'' and true` is `''`, `'x' or y` is `'x'`).
//! MyBatis then feeds that value through `ExpressionEvaluator`'s truth rule
//! ([`is_true`]: Boolean as-is, Number non-zero, everything else non-null), so
//! the quirk is visible only when the deciding operand is a falsy non-boolean.
//!
//! Deliberately unsupported (parse error, `message_key = ognl.unsupported`):
//! method calls outside that whitelist, static references
//! (`@java.lang.Math@max`), constructors (`new ...`), OGNL variables (`#var`),
//! ternary `?:`, lambdas, assignments.
//!
//! Values are `serde_json::Value`, the only representation the engine and the
//! MCP layer share. Property access follows map semantics: a missing key
//! resolves to `null` (never an error), which is how MyBatis sees a Map-based
//! parameter object.

use serde_json::Value;

pub const KEY_UNSUPPORTED: &str = "ognl.unsupported";
pub const KEY_EVAL_FAILED: &str = "ognl.eval_failed";

/// A parse/evaluation failure carrying a stable message key and a detail
/// string for diagnostics (never shown as-is to users).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OgnlError {
    pub message_key: &'static str,
    pub detail: String,
}

impl OgnlError {
    fn unsupported(detail: impl Into<String>) -> Self {
        Self {
            message_key: KEY_UNSUPPORTED,
            detail: detail.into(),
        }
    }

    fn eval(detail: impl Into<String>) -> Self {
        Self {
            message_key: KEY_EVAL_FAILED,
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(Value),
    /// `{a, b, 'x'}` — the only list syntax MyBatis mappers use, for
    /// `test="status in {'A', 'B'}"`.
    List(Vec<Expr>),
    Root(String),
    Chain(Box<Expr>, Vec<Step>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Property(String),
    /// A call from the supported whitelist, with its arguments. Only the
    /// parser can build one, so an unknown method name never reaches
    /// evaluation.
    Method(Method, Vec<Expr>),
    /// `.getX()` / `.isX()`: the OGNL property form, carrying the property the
    /// JavaBeans rule maps the name to (`getTitle()` → `title`, `getURL()` →
    /// `URL`).
    Getter(String),
    Index(Box<Expr>),
}

/// Methods the restricted subset understands. `size` / `isEmpty` / `length`
/// cover the canonical `ids != null and ids.size() > 0` guard around
/// `<foreach>`; the string and map ones cover the CLI-style filters
/// (`name.contains('x')`, `map.containsKey('k')`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Size,
    IsEmpty,
    Length,
    Contains,
    StartsWith,
    EndsWith,
    ContainsKey,
    ToString,
}

impl Method {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "size" => Some(Self::Size),
            "isEmpty" => Some(Self::IsEmpty),
            "length" => Some(Self::Length),
            "contains" => Some(Self::Contains),
            "startsWith" => Some(Self::StartsWith),
            "endsWith" => Some(Self::EndsWith),
            "containsKey" => Some(Self::ContainsKey),
            "toString" => Some(Self::ToString),
            _ => None,
        }
    }

    fn arity(self) -> usize {
        match self {
            Self::Size | Self::IsEmpty | Self::Length | Self::ToString => 0,
            Self::Contains | Self::StartsWith | Self::EndsWith | Self::ContainsKey => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    /// Additive `+`: numeric sum, or string concatenation when either side is
    /// a string. Needed by the canonical `<bind value="'%' + name + '%'"/>`.
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    /// `a in {1, 2}` / `a not in list`: membership, string containment for a
    /// string right-hand side, key presence for a map.
    In,
    NotIn,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Number(String),
    Str(String),
    Sym(&'static str),
    Eof,
}

struct Lexer<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn bytes(&self) -> &'a [u8] {
        self.text.as_bytes()
    }

    fn skip_ws(&mut self) {
        while self.pos < self.text.len() && self.bytes()[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn next(&mut self) -> Result<Tok, OgnlError> {
        self.skip_ws();
        if self.pos >= self.text.len() {
            return Ok(Tok::Eof);
        }
        let b = self.bytes()[self.pos];
        if b.is_ascii_digit() {
            return Ok(Tok::Number(self.read_number()));
        }
        if b == b'\'' || b == b'"' {
            return self.read_string(b);
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = self.pos;
            while self.pos < self.text.len() {
                let c = self.bytes()[self.pos];
                if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            return Ok(Tok::Ident(self.text[start..self.pos].to_string()));
        }
        let two = &self.text[self.pos..(self.pos + 2).min(self.text.len())];
        let sym = match two {
            "==" => Some("=="),
            "!=" => Some("!="),
            ">=" => Some(">="),
            "<=" => Some("<="),
            "&&" => Some("&&"),
            "||" => Some("||"),
            _ => None,
        };
        if let Some(sym) = sym {
            self.pos += 2;
            return Ok(Tok::Sym(sym));
        }
        let single = match b {
            b'>' => ">",
            b'<' => "<",
            b'!' => "!",
            b'(' => "(",
            b')' => ")",
            b'[' => "[",
            b']' => "]",
            b'{' => "{",
            b'}' => "}",
            b'.' => ".",
            b',' => ",",
            b'+' => "+",
            b'-' => "-",
            b'*' => "*",
            b'/' => "/",
            b'%' => "%",
            b':' => ":",
            b'?' => "?",
            b'@' => "@",
            b'#' => "#",
            _ => {
                return Err(OgnlError::unsupported(format!(
                    "unexpected character '{}' at offset {}",
                    b as char, self.pos
                )));
            }
        };
        self.pos += 1;
        Ok(Tok::Sym(single))
    }

    fn read_number(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.text.len() && self.bytes()[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos < self.text.len()
            && self.bytes()[self.pos] == b'.'
            && self.pos + 1 < self.text.len()
            && self.bytes()[self.pos + 1].is_ascii_digit()
        {
            self.pos += 1;
            while self.pos < self.text.len() && self.bytes()[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if self.pos < self.text.len()
            && (self.bytes()[self.pos] == b'e' || self.bytes()[self.pos] == b'E')
        {
            let save = self.pos;
            self.pos += 1;
            if self.pos < self.text.len()
                && (self.bytes()[self.pos] == b'+' || self.bytes()[self.pos] == b'-')
            {
                self.pos += 1;
            }
            if self.pos < self.text.len() && self.bytes()[self.pos].is_ascii_digit() {
                while self.pos < self.text.len() && self.bytes()[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            } else {
                self.pos = save;
            }
        }
        self.text[start..self.pos].to_string()
    }

    fn read_string(&mut self, quote: u8) -> Result<Tok, OgnlError> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.text.len() {
            let b = self.bytes()[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(Tok::Str(out));
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.text.len() {
                    break;
                }
                let esc = self.bytes()[self.pos];
                self.pos += 1;
                match esc {
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'\\' => out.push('\\'),
                    b'\'' => out.push('\''),
                    b'"' => out.push('"'),
                    other => out.push(other as char),
                }
                continue;
            }
            let ch = self.text[self.pos..].chars().next().unwrap_or('?');
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        Err(OgnlError::unsupported("unterminated string literal"))
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Tok,
    /// One token of lookahead, filled by [`Parser::peek`]. Only `not in` needs
    /// it: the parser cannot rewind the lexer, and `not` is an operator both as
    /// a prefix (`not a`) and as the head of a binary one (`a not in b`).
    ahead: Option<Tok>,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Result<Self, OgnlError> {
        let mut lexer = Lexer::new(text);
        let current = lexer.next()?;
        Ok(Self {
            lexer,
            current,
            ahead: None,
        })
    }

    fn advance(&mut self) -> Result<(), OgnlError> {
        self.current = match self.ahead.take() {
            Some(token) => token,
            None => self.lexer.next()?,
        };
        Ok(())
    }

    /// The token after `current`, read without consuming it.
    fn peek(&mut self) -> Result<&Tok, OgnlError> {
        if self.ahead.is_none() {
            self.ahead = Some(self.lexer.next()?);
        }
        Ok(self.ahead.as_ref().expect("just filled"))
    }

    fn is_ident(&self, name: &str) -> bool {
        matches!(&self.current, Tok::Ident(i) if i == name)
    }

    fn is_sym(&self, sym: &str) -> bool {
        matches!(&self.current, Tok::Sym(s) if *s == sym)
    }

    fn parse_expression(&mut self) -> Result<Expr, OgnlError> {
        let expr = self.parse_or()?;
        if !matches!(self.current, Tok::Eof) {
            return Err(OgnlError::unsupported(format!(
                "unexpected trailing token {:?}",
                self.current
            )));
        }
        Ok(expr)
    }

    fn parse_or(&mut self) -> Result<Expr, OgnlError> {
        let mut left = self.parse_and()?;
        loop {
            let is_or = self.is_ident("or") || self.is_sym("||");
            if !is_or {
                return Ok(left);
            }
            self.advance()?;
            let right = self.parse_and()?;
            left = Expr::Binary(Op::Or, Box::new(left), Box::new(right));
        }
    }

    fn parse_and(&mut self) -> Result<Expr, OgnlError> {
        let mut left = self.parse_cmp()?;
        loop {
            let is_and = self.is_ident("and") || self.is_sym("&&");
            if !is_and {
                return Ok(left);
            }
            self.advance()?;
            let right = self.parse_cmp()?;
            left = Expr::Binary(Op::And, Box::new(left), Box::new(right));
        }
    }

    /// Unary `!` / `not` binds tighter than any comparison, as in OGNL:
    /// `!a == b` is `(!a) == b`.
    fn parse_not(&mut self) -> Result<Expr, OgnlError> {
        if self.is_ident("not") || self.is_sym("!") {
            self.advance()?;
            let inner = self.parse_not()?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        self.parse_chain()
    }

    fn parse_cmp(&mut self) -> Result<Expr, OgnlError> {
        let left = self.parse_add()?;
        // Copied out so the `not in` arm can peek and advance while matching.
        let current = self.current.clone();
        let op = match &current {
            Tok::Sym("==") => Some(Op::Eq),
            Tok::Sym("!=") => Some(Op::Ne),
            Tok::Sym(">") => Some(Op::Gt),
            Tok::Sym(">=") => Some(Op::Ge),
            Tok::Sym("<") => Some(Op::Lt),
            Tok::Sym("<=") => Some(Op::Le),
            Tok::Ident(word) => match word.as_str() {
                "eq" => Some(Op::Eq),
                "neq" => Some(Op::Ne),
                "gt" => Some(Op::Gt),
                "gte" => Some(Op::Ge),
                "lt" => Some(Op::Lt),
                "lte" => Some(Op::Le),
                "in" => Some(Op::In),
                "not" if matches!(self.peek()?, Tok::Ident(next) if next == "in") => {
                    // `not in` consumes both words; the peeked `in` must not
                    // reach the lexer a second time.
                    self.advance()?;
                    Some(Op::NotIn)
                }
                _ => None,
            },
            _ => None,
        };
        let Some(op) = op else {
            return Ok(left);
        };
        self.advance()?;
        let right = self.parse_add()?;
        Ok(Expr::Binary(op, Box::new(left), Box::new(right)))
    }

    /// Additive `+` / `-`, binding tighter than any comparison (OGNL
    /// precedence): `id + 1 > 6` is `(id + 1) > 6`.
    fn parse_add(&mut self) -> Result<Expr, OgnlError> {
        let mut left = self.parse_mul()?;
        loop {
            let op = if self.is_sym("+") {
                Op::Add
            } else if self.is_sym("-") {
                Op::Sub
            } else {
                return Ok(left);
            };
            self.advance()?;
            let right = self.parse_mul()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
    }

    /// Multiplicative `*` / `/` / `%`, binding tighter than `+` / `-`.
    fn parse_mul(&mut self) -> Result<Expr, OgnlError> {
        let mut left = self.parse_operand()?;
        loop {
            let op = if self.is_sym("*") {
                Op::Mul
            } else if self.is_sym("/") {
                Op::Div
            } else if self.is_sym("%") {
                Op::Mod
            } else {
                return Ok(left);
            };
            self.advance()?;
            let right = self.parse_operand()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
    }

    fn parse_operand(&mut self) -> Result<Expr, OgnlError> {
        if self.is_sym("-") {
            self.advance()?;
            let inner = self.parse_operand()?;
            return Ok(Expr::Neg(Box::new(inner)));
        }
        if self.is_sym("+") {
            self.advance()?;
            return self.parse_operand();
        }
        self.parse_not()
    }

    fn parse_chain(&mut self) -> Result<Expr, OgnlError> {
        let mut expr = self.parse_primary()?;
        let mut steps = Vec::new();
        loop {
            if self.is_sym(".") {
                self.advance()?;
                let name = match &self.current {
                    Tok::Ident(name) => name.clone(),
                    other => {
                        return Err(OgnlError::unsupported(format!(
                            "expected a property name, got {other:?}"
                        )));
                    }
                };
                self.advance()?;
                if self.is_sym("(") {
                    let args = self.parse_args()?;
                    if let Some(method) = Method::from_name(&name) {
                        if args.len() != method.arity() {
                            return Err(OgnlError::unsupported(format!(
                                "method call .{name}() takes {} argument(s), got {}",
                                method.arity(),
                                args.len()
                            )));
                        }
                        steps.push(Step::Method(method, args));
                        continue;
                    }
                    // OGNL property form: `obj.getTitle()` ≡ `obj.title`.
                    if let Some(property) = getter_property(&name) {
                        if !args.is_empty() {
                            return Err(OgnlError::unsupported(format!(
                                "getter .{name}(...) with arguments is outside the supported subset"
                            )));
                        }
                        steps.push(Step::Getter(property));
                        continue;
                    }
                    return Err(OgnlError::unsupported(format!(
                        "method call .{name}(...) is outside the supported subset"
                    )));
                }
                steps.push(Step::Property(name));
                continue;
            }
            if self.is_sym("[") {
                self.advance()?;
                let index = self.parse_or()?;
                if !self.is_sym("]") {
                    return Err(OgnlError::unsupported("missing ']'"));
                }
                self.advance()?;
                steps.push(Step::Index(Box::new(index)));
                continue;
            }
            break;
        }
        if steps.is_empty() {
            Ok(expr)
        } else {
            expr = Expr::Chain(Box::new(expr), steps);
            Ok(expr)
        }
    }

    /// `( expr, expr, … )` — the arguments of a whitelisted call.
    fn parse_args(&mut self) -> Result<Vec<Expr>, OgnlError> {
        // The caller stands on "(".
        self.advance()?;
        let mut args = Vec::new();
        if self.is_sym(")") {
            self.advance()?;
            return Ok(args);
        }
        loop {
            args.push(self.parse_or()?);
            if self.is_sym(",") {
                self.advance()?;
                continue;
            }
            if self.is_sym(")") {
                self.advance()?;
                return Ok(args);
            }
            return Err(OgnlError::unsupported("missing ')' in the argument list"));
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, OgnlError> {
        match self.current.clone() {
            Tok::Number(raw) => {
                self.advance()?;
                let value = parse_number_value(&raw);
                Ok(Expr::Literal(value))
            }
            Tok::Str(s) => {
                self.advance()?;
                Ok(Expr::Literal(Value::String(s)))
            }
            Tok::Ident(name) => match name.as_str() {
                "true" => {
                    self.advance()?;
                    Ok(Expr::Literal(Value::Bool(true)))
                }
                "false" => {
                    self.advance()?;
                    Ok(Expr::Literal(Value::Bool(false)))
                }
                "null" => {
                    self.advance()?;
                    Ok(Expr::Literal(Value::Null))
                }
                "new" => Err(OgnlError::unsupported(
                    "constructor calls are not supported",
                )),
                "in" | "and" | "or" | "not" | "eq" | "neq" | "gt" | "gte" | "lt" | "lte" => {
                    Err(OgnlError::unsupported(format!(
                        "operator '{name}' used without a left operand"
                    )))
                }
                _ => {
                    self.advance()?;
                    if self.is_sym("(") {
                        return Err(OgnlError::unsupported(format!(
                            "method call {name}() is outside the supported subset"
                        )));
                    }
                    Ok(Expr::Root(name))
                }
            },
            Tok::Sym("(") => {
                self.advance()?;
                let inner = self.parse_or()?;
                if !self.is_sym(")") {
                    return Err(OgnlError::unsupported("missing ')'"));
                }
                self.advance()?;
                Ok(inner)
            }
            Tok::Sym("{") => {
                self.advance()?;
                let mut items = Vec::new();
                if self.is_sym("}") {
                    self.advance()?;
                    return Ok(Expr::List(items));
                }
                loop {
                    items.push(self.parse_or()?);
                    if self.is_sym(",") {
                        self.advance()?;
                        continue;
                    }
                    if self.is_sym("}") {
                        self.advance()?;
                        return Ok(Expr::List(items));
                    }
                    return Err(OgnlError::unsupported("missing '}' in the list literal"));
                }
            }
            Tok::Sym("@") => Err(OgnlError::unsupported(
                "static references (@Class@field / @Class@method) are not supported",
            )),
            Tok::Sym("#") => Err(OgnlError::unsupported(
                "OGNL variables (#var) are not supported",
            )),
            other => Err(OgnlError::unsupported(format!(
                "unexpected token {other:?} at expression start"
            ))),
        }
    }
}

fn parse_number_value(raw: &str) -> Value {
    if !raw.contains('.')
        && !raw.contains('e')
        && !raw.contains('E')
        && let Ok(i) = raw.parse::<i64>()
    {
        return Value::Number(i.into());
    }
    match raw.parse::<f64>() {
        Ok(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Err(_) => Value::Null,
    }
}

/// Parses `text` into an expression tree.
pub fn parse(text: &str) -> Result<Expr, OgnlError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(OgnlError::unsupported("empty expression"));
    }
    let mut parser = Parser::new(trimmed)?;
    parser.parse_expression()
}

/// Parses and evaluates an expression against the binding map.
pub fn evaluate(
    text: &str,
    bindings: &std::collections::BTreeMap<String, Value>,
) -> Result<Value, OgnlError> {
    let expr = parse(text)?;
    eval(&expr, bindings)
}

fn eval(
    expr: &Expr,
    bindings: &std::collections::BTreeMap<String, Value>,
) -> Result<Value, OgnlError> {
    match expr {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::List(items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(eval(item, bindings)?);
            }
            Ok(Value::Array(values))
        }
        Expr::Root(name) => Ok(bindings.get(name).cloned().unwrap_or(Value::Null)),
        Expr::Neg(inner) => match eval(inner, bindings)? {
            Value::Number(n) => {
                let negated = match n.as_i64() {
                    Some(i) => Value::Number((-i).into()),
                    None => match n.as_f64() {
                        Some(f) => serde_json::Number::from_f64(-f)
                            .map(Value::Number)
                            .unwrap_or(Value::Null),
                        None => return Err(OgnlError::eval("not a number")),
                    },
                };
                Ok(negated)
            }
            other => Err(OgnlError::eval(format!(
                "unary minus on a non-number: {other}"
            ))),
        },
        Expr::Not(inner) => Ok(Value::Bool(!truthy(&eval(inner, bindings)?))),
        Expr::Chain(base, steps) => {
            let mut value = eval(base, bindings)?;
            for step in steps {
                value = eval_step(step, value, bindings)?;
            }
            Ok(value)
        }
        Expr::Binary(op, left, right) => match op {
            // OGNL `ASTAnd` / `ASTOr` answer with the deciding *operand*, not a
            // `Boolean` (`'' and true` is `''`). The truth rule is applied by
            // the caller (`is_true`), exactly as MyBatis does.
            Op::And => {
                let l = eval(left, bindings)?;
                if !truthy(&l) {
                    return Ok(l);
                }
                eval(right, bindings)
            }
            Op::Or => {
                let l = eval(left, bindings)?;
                if truthy(&l) {
                    return Ok(l);
                }
                eval(right, bindings)
            }
            Op::Add => Ok(add(&eval(left, bindings)?, &eval(right, bindings)?)),
            Op::Sub | Op::Mul | Op::Div | Op::Mod => {
                arithmetic(*op, &eval(left, bindings)?, &eval(right, bindings)?)
            }
            Op::In | Op::NotIn => {
                let contained = contains(&eval(right, bindings)?, &eval(left, bindings)?);
                Ok(Value::Bool(if *op == Op::In {
                    contained
                } else {
                    !contained
                }))
            }
            Op::Eq => Ok(Value::Bool(equals(
                &eval(left, bindings)?,
                &eval(right, bindings)?,
            ))),
            Op::Ne => Ok(Value::Bool(!equals(
                &eval(left, bindings)?,
                &eval(right, bindings)?,
            ))),
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                let ordering = compare(&eval(left, bindings)?, &eval(right, bindings)?)?;
                let ok = match op {
                    Op::Lt => ordering < 0,
                    Op::Le => ordering <= 0,
                    Op::Gt => ordering > 0,
                    Op::Ge => ordering >= 0,
                    _ => unreachable!(),
                };
                Ok(Value::Bool(ok))
            }
        },
    }
}

fn eval_step(
    step: &Step,
    value: Value,
    bindings: &std::collections::BTreeMap<String, Value>,
) -> Result<Value, OgnlError> {
    match step {
        Step::Property(name) => read_property(value, name),
        // The OGNL property form reads the same slot (`getTitle()` ≡ `title`).
        Step::Getter(name) => read_property(value, name),
        Step::Method(method, arg_exprs) => {
            let mut args = Vec::with_capacity(arg_exprs.len());
            for expr in arg_exprs {
                args.push(eval(expr, bindings)?);
            }
            eval_method(*method, value, &args)
        }
        Step::Index(index) => {
            let index_value = eval(index, bindings)?;
            match value {
                Value::Array(items) => {
                    let idx = index_value
                        .as_i64()
                        .ok_or_else(|| OgnlError::eval("array index is not an integer"))?;
                    if idx < 0 || idx as usize >= items.len() {
                        return Err(OgnlError::eval(format!(
                            "array index {idx} out of bounds (len {})",
                            items.len()
                        )));
                    }
                    Ok(items[idx as usize].clone())
                }
                Value::Object(map) => match index_value.as_str() {
                    Some(key) => Ok(map.get(key).cloned().unwrap_or(Value::Null)),
                    None => Err(OgnlError::eval("map key must be a string")),
                },
                other => Err(OgnlError::eval(format!(
                    "cannot index {}",
                    type_name(&other)
                ))),
            }
        }
    }
}

/// OGNL property access: a map key, the `size` / `length` / `isEmpty` views of
/// a collection or string, `null` on a `null` receiver.
fn read_property(value: Value, name: &str) -> Result<Value, OgnlError> {
    match value {
        Value::Object(map) => {
            if let Some(value) = map.get(name) {
                return Ok(value.clone());
            }
            // OGNL exposes the map size as the `size` property.
            if name == "size" {
                Ok(Value::Number((map.len() as i64).into()))
            } else {
                Ok(Value::Null)
            }
        }
        Value::Null => Ok(Value::Null),
        Value::Array(items) if name == "size" || name == "length" => {
            Ok(Value::Number((items.len() as i64).into()))
        }
        Value::String(s) if name == "size" || name == "length" => {
            Ok(Value::Number((s.chars().count() as i64).into()))
        }
        other => Err(OgnlError::eval(format!(
            "cannot read property '{name}' of {}",
            type_name(&other)
        ))),
    }
}

/// The JavaBeans property a `getX` / `isX` method name stands for
/// (`getTitle` → `title`, `isActive` → `active`, `getURL` → `URL`).
///
/// `None` means "not a getter": the name has no prefix, or nothing follows it.
/// A whitelisted method name is checked first by the caller, so `isEmpty()` is
/// never read as the property `empty`.
fn getter_property(name: &str) -> Option<String> {
    let rest = name
        .strip_prefix("get")
        .or_else(|| name.strip_prefix("is"))?;
    let first = rest.chars().next()?;
    if !first.is_uppercase() {
        return None;
    }
    // JavaBeans `decapitalize`: `getName` → `name`, but two leading capitals
    // are left alone (`getURL` → `URL`) because the leading run is an acronym.
    if rest.chars().nth(1).is_some_and(char::is_uppercase) {
        return Some(rest.to_string());
    }
    let mut out = String::with_capacity(rest.len());
    out.extend(first.to_lowercase());
    out.push_str(&rest[first.len_utf8()..]);
    Some(out)
}

/// Evaluates a whitelisted call. A `null` receiver is `null` (never an error)
/// so a chain over a missing map key stays falsy; a receiver the method is not
/// defined for is an evaluation error, as in OGNL.
fn eval_method(method: Method, value: Value, args: &[Value]) -> Result<Value, OgnlError> {
    let first = args.first();
    match method {
        Method::Contains => match value {
            Value::Null => Ok(Value::Null),
            Value::Array(items) => {
                let target = first.unwrap_or(&Value::Null);
                Ok(Value::Bool(items.iter().any(|item| equals(item, target))))
            }
            Value::String(s) => match first {
                None | Some(Value::Null) => Ok(Value::Null),
                Some(other) => Ok(Value::Bool(s.contains(&add_text(other)))),
            },
            other => Err(OgnlError::eval(format!(
                "contains() is not defined for {}",
                type_name(&other)
            ))),
        },
        Method::ContainsKey => match value {
            Value::Null => Ok(Value::Null),
            Value::Object(map) => match first {
                None | Some(Value::Null) => Ok(Value::Null),
                Some(other) => Ok(Value::Bool(
                    other.as_str().is_some_and(|key| map.contains_key(key)),
                )),
            },
            other => Err(OgnlError::eval(format!(
                "containsKey() is not defined for {}",
                type_name(&other)
            ))),
        },
        Method::StartsWith | Method::EndsWith => {
            let name = if method == Method::StartsWith {
                "startsWith"
            } else {
                "endsWith"
            };
            match value {
                Value::Null => Ok(Value::Null),
                Value::String(s) => match first {
                    None | Some(Value::Null) => Ok(Value::Null),
                    Some(other) => {
                        let needle = add_text(other);
                        Ok(Value::Bool(if method == Method::StartsWith {
                            s.starts_with(&needle)
                        } else {
                            s.ends_with(&needle)
                        }))
                    }
                },
                other => Err(OgnlError::eval(format!(
                    "{name}() is not defined for {}",
                    type_name(&other)
                ))),
            }
        }
        Method::ToString => match value {
            Value::Null => Ok(Value::Null),
            Value::String(s) => Ok(Value::String(s)),
            other => Ok(Value::String(other.to_string())),
        },
        Method::Size => match value {
            Value::Null => Ok(Value::Null),
            Value::Array(items) => Ok(Value::Number((items.len() as i64).into())),
            Value::Object(map) => Ok(Value::Number((map.len() as i64).into())),
            Value::String(s) => Ok(Value::Number((s.chars().count() as i64).into())),
            other => Err(OgnlError::eval(format!(
                "size() is not defined for {}",
                type_name(&other)
            ))),
        },
        Method::IsEmpty => match value {
            Value::Null => Ok(Value::Null),
            Value::Array(items) => Ok(Value::Bool(items.is_empty())),
            Value::Object(map) => Ok(Value::Bool(map.is_empty())),
            Value::String(s) => Ok(Value::Bool(s.is_empty())),
            other => Err(OgnlError::eval(format!(
                "isEmpty() is not defined for {}",
                type_name(&other)
            ))),
        },
        Method::Length => match value {
            Value::Null => Ok(Value::Null),
            Value::Array(items) => Ok(Value::Number((items.len() as i64).into())),
            Value::String(s) => Ok(Value::Number((s.chars().count() as i64).into())),
            other => Err(OgnlError::eval(format!(
                "length() is not defined for {}",
                type_name(&other)
            ))),
        },
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// OGNL `+`: a numeric sum when both sides are numbers (and neither is a
/// string), otherwise `String.valueOf` concatenation. `null` renders as
/// `"null"`, matching OGNL's default conversion for `<bind>` expressions.
fn add(left: &Value, right: &Value) -> Value {
    let stringish = matches!(left, Value::String(_)) || matches!(right, Value::String(_));
    if !stringish {
        if let (Some(a), Some(b)) = (left.as_i64(), right.as_i64()) {
            return Value::Number(a.saturating_add(b).into());
        }
        if let (Some(a), Some(b)) = (as_f64(left), as_f64(right))
            && let Some(sum) = serde_json::Number::from_f64(a + b)
        {
            return Value::Number(sum);
        }
    }
    Value::String(format!("{}{}", add_text(left), add_text(right)))
}

fn add_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

/// `- * / %` on two numbers; anything else (a string, `null`, a collection) is
/// an evaluation error rather than a silently wrong value, and a zero divisor
/// is one too (`OGNL` throws `ArithmeticException`, MyBatis would fail the
/// statement — the caller degrades it to a note instead).
///
/// Integer operands stay integers (`5 / 2` is `2`, like Java's `Integer`
/// arithmetic); a float on either side switches the whole operation to `f64`.
fn arithmetic(op: Op, left: &Value, right: &Value) -> Result<Value, OgnlError> {
    let (Value::Number(a), Value::Number(b)) = (left, right) else {
        return Err(OgnlError::eval(format!(
            "arithmetic on a non-number: {} and {}",
            type_name(left),
            type_name(right)
        )));
    };
    let symbol = match op {
        Op::Sub => "-",
        Op::Mul => "*",
        Op::Div => "/",
        Op::Mod => "%",
        _ => unreachable!("only the four multiplicative/additive operators"),
    };
    if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
        if matches!(op, Op::Div | Op::Mod) && y == 0 {
            return Err(OgnlError::eval("division by zero"));
        }
        let value = match op {
            Op::Sub => x.checked_sub(y),
            Op::Mul => x.checked_mul(y),
            Op::Div => Some(x / y),
            Op::Mod => Some(x % y),
            _ => unreachable!(),
        };
        if let Some(value) = value {
            return Ok(Value::Number(value.into()));
        }
        // Overflow: fall through to the float form instead of wrapping.
    }
    let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else {
        return Err(OgnlError::eval(format!(
            "arithmetic on a non-finite number: {a} {symbol} {b}"
        )));
    };
    let value = match op {
        Op::Sub => x - y,
        Op::Mul => x * y,
        Op::Div => {
            if y == 0.0 {
                return Err(OgnlError::eval("division by zero"));
            }
            x / y
        }
        Op::Mod => {
            if y == 0.0 {
                return Err(OgnlError::eval("division by zero"));
            }
            x % y
        }
        _ => unreachable!("only the four multiplicative/additive operators"),
    };
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .ok_or_else(|| OgnlError::eval(format!("{a} {symbol} {b} is not a finite number")))
}

/// OGNL `in`: a collection answers membership, a string answers substring
/// containment, a map answers key presence.
fn contains(container: &Value, target: &Value) -> bool {
    match container {
        Value::Array(items) => items.iter().any(|item| equals(item, target)),
        Value::String(s) => s.contains(&match target {
            Value::Null => String::new(),
            other => add_text(other),
        }),
        Value::Object(map) => match target.as_str() {
            Some(key) => map.contains_key(key),
            None => false,
        },
        _ => false,
    }
}

fn equals(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::String(_), Value::String(_)) => left == right,
        (Value::Bool(_), Value::Bool(_)) => left == right,
        (Value::Number(_), Value::Number(_)) => as_f64(left) == as_f64(right),
        (Value::Number(_), Value::String(_)) | (Value::String(_), Value::Number(_)) => {
            match (as_f64(left), as_f64(right)) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
        }
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => left == right,
        _ => false,
    }
}

/// Returns `-1`, `0` or `1`; an incomparable pair is an evaluation error.
fn compare(left: &Value, right: &Value) -> Result<i32, OgnlError> {
    match (left, right) {
        (Value::String(a), Value::String(b)) => Ok(match a.cmp(b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }),
        (Value::Null, _) | (_, Value::Null) => {
            Err(OgnlError::eval("ordering comparison against null"))
        }
        (a, b) => match (as_f64(a), as_f64(b)) {
            (Some(x), Some(y)) => Ok(if x < y {
                -1
            } else if x > y {
                1
            } else {
                0
            }),
            _ => Err(OgnlError::eval(format!(
                "incomparable operands: {} vs {}",
                type_name(a),
                type_name(b)
            ))),
        },
    }
}

/// OGNL `OgnlOps.booleanValue`: empty string / empty collection / zero are
/// false. Used by `and` / `or` / `not`.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// MyBatis `ExpressionEvaluator.evaluateBoolean`: a Boolean keeps its value, a
/// Number is true when non-zero, anything else is true when non-null
/// (an empty string is true here — unlike [`truthy`]).
pub fn is_true(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        other => !other.is_null(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn bindings() -> BTreeMap<String, Value> {
        let mut map = BTreeMap::new();
        map.insert("id".into(), json!(7));
        map.insert("name".into(), json!("Ada"));
        map.insert("empty".into(), json!(""));
        map.insert("active".into(), json!(true));
        map.insert("none".into(), Value::Null);
        map.insert("list".into(), json!([10, 20, 30]));
        map.insert("map".into(), json!({"k": "v", "n": 2}));
        map.insert(
            "user".into(),
            json!({"name": "Bob", "address": {"city": "Sz"}}),
        );
        // The JavaBeans surface `getX()` / `isX()` is read against.
        map.insert(
            "getter".into(),
            json!({"name": "Title", "title": "Heading", "active": false, "URL": "http://x"}),
        );
        map.insert("zero".into(), json!(0));
        map
    }

    fn truth(text: &str) -> bool {
        let b = bindings();
        let value = evaluate(text, &b).unwrap_or_else(|e| panic!("{text}: {}", e.detail));
        is_true(&value)
    }

    #[test]
    fn numeric_comparisons() {
        assert!(truth("id == 7"));
        assert!(truth("id != 8"));
        assert!(truth("id > 6"));
        assert!(truth("id >= 7"));
        assert!(truth("id < 8"));
        assert!(truth("id <= 7"));
    }

    #[test]
    fn word_comparison_operators() {
        assert!(truth("id gt 6"));
        assert!(truth("id gte 7"));
        assert!(truth("id lt 8"));
        assert!(truth("id lte 7"));
        assert!(truth("id eq 7"));
        assert!(truth("id neq 8"));
    }

    #[test]
    fn null_checks_and_string_literals() {
        assert!(truth("none == null"));
        assert_eq!(evaluate("none != null", &bindings()).unwrap(), json!(false));
        assert!(truth("name == 'Ada'"));
        assert!(truth("name != \"Bob\""));
    }

    #[test]
    fn boolean_operators_short_circuit() {
        assert!(truth("active and id == 7"));
        assert!(truth("active && name == 'Ada'"));
        assert!(!truth("active && name == 'Bob'"));
        assert!(truth("!active == false"));
        assert!(truth("not (id == 8)"));
        assert!(truth("id == 8 or active"));
        assert!(!truth("id == 8 || id == 9"));
    }

    #[test]
    fn property_navigation_and_indexing() {
        assert!(truth("user.name == 'Bob'"));
        assert!(truth("user.address.city == 'Sz'"));
        assert!(truth("list[0] == 10"));
        assert!(truth("list[2] > list[1]"));
        assert!(truth("map['k'] == 'v'"));
        assert!(truth("map.k == 'v'"));
        assert_eq!(
            evaluate("user.address.city", &bindings()).unwrap(),
            json!("Sz")
        );
    }

    #[test]
    fn additive_concatenates_strings_and_sums_numbers() {
        let b = bindings();
        assert_eq!(evaluate("'%' + name + '%'", &b).unwrap(), json!("%Ada%"));
        assert_eq!(evaluate("'a' + 'b'", &b).unwrap(), json!("ab"));
        assert_eq!(evaluate("'n=' + id", &b).unwrap(), json!("n=7"));
        assert_eq!(evaluate("id + 1", &b).unwrap(), json!(8));
        assert_eq!(evaluate("id + 1.5", &b).unwrap(), json!(8.5));
        assert!(truth("id + 1 > 6"));
        assert!(!truth("id + 1 > 8"));
    }

    #[test]
    fn list_size_property() {
        assert!(truth("list.size == 3"));
        assert!(truth("list.size > 0"));
        assert!(truth("name.size == 3"));
        assert!(truth("map.size == 2"));
    }

    #[test]
    fn missing_map_key_is_null_not_an_error() {
        assert!(truth("absent == null"));
        assert!(truth("absent.deeply.nested == null"));
    }

    #[test]
    fn empty_string_is_true_for_test_while_and_answers_with_the_operand() {
        assert!(truth("empty"));
        // `and` / `or` answer with the deciding *operand* (OGNL
        // `ASTAnd`/`ASTOr`), so the falsy `''` comes back unchanged and
        // MyBatis' truth rule (`is_true`) calls any non-null string true. That
        // reads odd, but it is what a running application does too.
        assert_eq!(evaluate("empty and true", &bindings()).unwrap(), json!(""));
        assert!(truth("empty and true"));
        assert!(truth("not empty"));
    }

    #[test]
    fn and_or_return_the_operand_not_a_boolean() {
        let b = bindings();
        assert_eq!(evaluate("'' or name", &b).unwrap(), json!("Ada"));
        assert_eq!(evaluate("name or id", &b).unwrap(), json!("Ada"));
        assert_eq!(evaluate("name and id", &b).unwrap(), json!(7));
        assert_eq!(evaluate("none or name", &b).unwrap(), json!("Ada"));
        assert_eq!(evaluate("zero and id", &b).unwrap(), json!(0));
        // A boolean still comes back when it is the deciding operand.
        assert_eq!(evaluate("active or id", &b).unwrap(), json!(true));
        assert_eq!(evaluate("false and id", &b).unwrap(), json!(false));
    }

    #[test]
    fn zero_number_is_false() {
        assert!(!truth("zero"));
        assert!(truth("zero == 0"));
    }

    #[test]
    fn static_calls_are_rejected() {
        let err = parse("@java.lang.Math@max(1, 2)").unwrap_err();
        assert_eq!(err.message_key, KEY_UNSUPPORTED);
        assert!(matches!(
            parse("@java.lang.Math@PI").unwrap_err().message_key,
            KEY_UNSUPPORTED
        ));
    }

    #[test]
    fn unknown_method_calls_are_rejected() {
        for text in [
            "name.trim()",
            "list.toArray()",
            "user.hashCode()",
            "user.getName(1)",
            "list.size(1)",
            "object.containsKey()",
        ] {
            assert_eq!(
                parse(text).unwrap_err().message_key,
                KEY_UNSUPPORTED,
                "{text}"
            );
        }
    }

    #[test]
    fn rejected_method_detail_names_the_method() {
        for (text, name) in [
            ("name.trim()", "trim"),
            ("user.hashCode()", "hashCode"),
            ("list.toArray()", "toArray"),
            ("user.getName(1)", "getName"),
            ("list.size(1)", "size"),
            ("object.containsKey()", "containsKey"),
        ] {
            let err = parse(text).unwrap_err();
            assert_eq!(err.message_key, KEY_UNSUPPORTED, "{text}");
            assert!(err.detail.contains(name), "{text}: {}", err.detail);
        }
    }

    #[test]
    fn size_method_guards_a_foreach_collection() {
        // The canonical MyBatis guard: a missing key short-circuits on the left
        // operand, so `.size()` is never evaluated and nothing fails.
        assert_eq!(
            evaluate("ids != null and ids.size() > 0", &bindings()).unwrap(),
            json!(false)
        );
        let mut with_ids = bindings();
        with_ids.insert("ids".into(), json!([1, 2]));
        assert_eq!(
            evaluate("ids != null and ids.size() > 0", &with_ids).unwrap(),
            json!(true)
        );
        with_ids.insert("ids".into(), json!([]));
        assert_eq!(
            evaluate("ids != null and ids.size() > 0", &with_ids).unwrap(),
            json!(false)
        );
    }

    #[test]
    fn size_method_counts_elements_and_characters() {
        let b = bindings();
        assert_eq!(evaluate("list.size()", &b).unwrap(), json!(3));
        assert_eq!(evaluate("map.size()", &b).unwrap(), json!(2));
        assert_eq!(evaluate("name.size()", &b).unwrap(), json!(3));
        assert_eq!(evaluate("missing.size()", &b).unwrap(), Value::Null);
        assert_eq!(evaluate("list.size() > 2", &b).unwrap(), json!(true));
    }

    #[test]
    fn is_empty_method_handles_all_collections_and_null() {
        let b = bindings();
        assert_eq!(evaluate("list.isEmpty()", &b).unwrap(), json!(false));
        assert_eq!(evaluate("map.isEmpty()", &b).unwrap(), json!(false));
        assert_eq!(evaluate("name.isEmpty()", &b).unwrap(), json!(false));
        assert_eq!(evaluate("empty.isEmpty()", &b).unwrap(), json!(true));
        assert_eq!(evaluate("missing.isEmpty()", &b).unwrap(), Value::Null);
        assert!(truth("name != null and name.isEmpty() == false"));
        assert_eq!(
            evaluate("ids.isEmpty()", &b).unwrap(),
            Value::Null,
            "a missing key is null, not an error"
        );
    }

    #[test]
    fn length_method_and_property_match_ognl_semantics() {
        let b = bindings();
        assert_eq!(evaluate("name.length()", &b).unwrap(), json!(3));
        assert_eq!(evaluate("list.length()", &b).unwrap(), json!(3));
        assert_eq!(evaluate("missing.length()", &b).unwrap(), Value::Null);
        assert_eq!(evaluate("name.length", &b).unwrap(), json!(3));
        assert_eq!(evaluate("list.length", &b).unwrap(), json!(3));
        assert!(truth("name != null and name.length() > 0"));
    }

    #[test]
    fn property_forms_agree_with_the_zero_argument_calls() {
        let b = bindings();
        for (property, call) in [
            ("list.size", "list.size()"),
            ("map.size", "map.size()"),
            ("name.size", "name.size()"),
            ("list.length", "list.length()"),
            ("name.length", "name.length()"),
        ] {
            assert_eq!(
                evaluate(property, &b).unwrap(),
                evaluate(call, &b).unwrap(),
                "{property} vs {call}"
            );
        }
    }

    #[test]
    fn a_real_size_key_wins_over_the_property_form_only() {
        let mut b = bindings();
        b.insert("tagged".into(), json!({"size": "XL", "n": 1}));
        assert_eq!(evaluate("tagged.size", &b).unwrap(), json!("XL"));
        assert_eq!(evaluate("tagged.size()", &b).unwrap(), json!(2));
    }

    #[test]
    fn search_statement_with_missing_ids_renders_exact_without_the_in_clause() {
        let xml = r#"<mapper namespace="com.example.UserMapper"><select id="search">
            SELECT * FROM users WHERE 1 = 1
            <if test="ids != null and ids.size() &gt; 0">
                AND id IN <foreach collection="ids" item="id" open="(" separator="," close=")">#{id}</foreach>
            </if>
        </select></mapper>"#;
        let out = crate::core::xml::render_statement(xml, "search", &json!({}));
        assert_eq!(out.confidence, crate::core::xml::Confidence::Exact);
        assert!(out.message_keys.is_empty(), "{:?}", out.message_keys);
        assert!(!out.sql.contains("id IN"), "{}", out.sql);

        let out = crate::core::xml::render_statement(xml, "search", &json!({"ids": [1, 2]}));
        assert_eq!(out.confidence, crate::core::xml::Confidence::Exact);
        assert!(out.sql.contains("id IN"), "{}", out.sql);
        assert_eq!(out.params, vec![json!(1), json!(2)]);
    }

    // C-02: calls with arguments ------------------------------------------

    #[test]
    fn string_and_collection_contains() {
        let b = bindings();
        assert_eq!(evaluate("name.contains('d')", &b).unwrap(), json!(true));
        assert_eq!(evaluate("name.contains('z')", &b).unwrap(), json!(false));
        assert_eq!(evaluate("list.contains(20)", &b).unwrap(), json!(true));
        assert_eq!(evaluate("list.contains(99)", &b).unwrap(), json!(false));
        assert_eq!(evaluate("list.contains('20')", &b).unwrap(), json!(true));
        assert!(truth("name.contains('Ad')"));
        // A null receiver stays null instead of failing the statement.
        assert_eq!(evaluate("missing.contains('x')", &b).unwrap(), Value::Null);
        // An object (Map) answers `containsKey`, not `contains`.
        assert_eq!(
            evaluate("map.contains('k')", &b).unwrap_err().message_key,
            KEY_EVAL_FAILED
        );
    }

    #[test]
    fn starts_with_ends_with_and_to_string() {
        let b = bindings();
        assert_eq!(evaluate("name.startsWith('Ad')", &b).unwrap(), json!(true));
        assert_eq!(evaluate("name.startsWith('ad')", &b).unwrap(), json!(false));
        assert_eq!(evaluate("name.endsWith('da')", &b).unwrap(), json!(true));
        assert_eq!(evaluate("name.endsWith('Ad')", &b).unwrap(), json!(false));
        assert_eq!(evaluate("id.toString()", &b).unwrap(), json!("7"));
        assert_eq!(evaluate("name.toString()", &b).unwrap(), json!("Ada"));
        assert_eq!(evaluate("missing.toString()", &b).unwrap(), Value::Null);
        assert!(truth("id.toString() == '7'"));
    }

    #[test]
    fn contains_key_reads_the_map_keys() {
        let b = bindings();
        assert_eq!(evaluate("map.containsKey('k')", &b).unwrap(), json!(true));
        assert_eq!(evaluate("map.containsKey('z')", &b).unwrap(), json!(false));
        assert_eq!(
            evaluate("map.containsKey(1)", &b).unwrap(),
            json!(false),
            "a non-string key cannot name a JSON object key"
        );
        assert_eq!(
            evaluate("missing.containsKey('k')", &b).unwrap(),
            Value::Null
        );
        assert!(truth("map.containsKey('n')"));
    }

    // C-03: `in` / `not in` and list literals ------------------------------

    #[test]
    fn in_and_not_in_over_a_list_literal() {
        let b = bindings();
        assert_eq!(evaluate("id in {7, 8}", &b).unwrap(), json!(true));
        assert_eq!(evaluate("id in {8, 9}", &b).unwrap(), json!(false));
        assert_eq!(evaluate("id not in {8, 9}", &b).unwrap(), json!(true));
        assert_eq!(evaluate("id not in {7, 8}", &b).unwrap(), json!(false));
        assert!(truth("name in {'Ada', 'Bob'}"));
        assert!(truth("id in {6, 7} and name not in {'Bob'}"));
    }

    #[test]
    fn in_over_a_bound_collection_string_and_map() {
        let b = bindings();
        assert_eq!(evaluate("20 in list", &b).unwrap(), json!(true));
        assert_eq!(evaluate("99 not in list", &b).unwrap(), json!(true));
        // A string container answers substring containment.
        assert_eq!(evaluate("'d' in name", &b).unwrap(), json!(true));
        assert_eq!(evaluate("'z' not in name", &b).unwrap(), json!(true));
        // A map answers key presence.
        assert_eq!(evaluate("'k' in map", &b).unwrap(), json!(true));
        assert_eq!(evaluate("'z' not in map", &b).unwrap(), json!(true));
        assert_eq!(evaluate("'k' not in map", &b).unwrap(), json!(false));
    }

    #[test]
    fn list_literals_keep_their_order_and_nest() {
        let b = bindings();
        assert_eq!(evaluate("{1, 'x'}", &b).unwrap(), json!([1, "x"]));
        assert_eq!(evaluate("{}", &b).unwrap(), json!([]));
        assert_eq!(evaluate("{id, name}", &b).unwrap(), json!([7, "Ada"]));
        assert_eq!(evaluate("{{1, 2}, {3}}", &b).unwrap(), json!([[1, 2], [3]]));
        assert_eq!(
            evaluate("{1, 2}.size()", &b).unwrap(),
            json!(2),
            "a list literal is a real value"
        );
    }

    // C-04: getter inference ----------------------------------------------

    #[test]
    fn getter_and_is_forms_read_the_property() {
        let b = bindings();
        assert_eq!(evaluate("user.getName()", &b).unwrap(), json!("Bob"));
        assert_eq!(evaluate("user.name", &b).unwrap(), json!("Bob"));
        assert_eq!(evaluate("getter.getName()", &b).unwrap(), json!("Title"));
        assert_eq!(evaluate("getter.name", &b).unwrap(), json!("Title"));
        assert_eq!(evaluate("getter.getTitle()", &b).unwrap(), json!("Heading"));
        assert_eq!(evaluate("getter.title", &b).unwrap(), json!("Heading"));
        assert_eq!(evaluate("getter.isActive()", &b).unwrap(), json!(false));
        assert_eq!(
            evaluate("getter.isActive() == false", &b).unwrap(),
            json!(true)
        );
        // JavaBeans keeps a leading acronym (`getURL()` ≡ `URL`).
        assert_eq!(evaluate("getter.getURL()", &b).unwrap(), json!("http://x"));
        assert_eq!(evaluate("getter.URL", &b).unwrap(), json!("http://x"));
        // A missing property resolves to null, not an error.
        assert_eq!(evaluate("user.getNickname()", &b).unwrap(), Value::Null);
    }

    #[test]
    fn the_whitelist_wins_over_the_getter_form() {
        let mut b = bindings();
        b.insert(
            "tagged".into(),
            json!({"empty": "yes", "isEmpty": "nope", "size": "XL"}),
        );
        // `isEmpty()` is the emptiness check, not the property `empty`.
        assert_eq!(evaluate("tagged.isEmpty()", &b).unwrap(), json!(false));
        assert_eq!(evaluate("tagged.empty", &b).unwrap(), json!("yes"));
    }

    // C-06: arithmetic -----------------------------------------------------

    #[test]
    fn arithmetic_operators() {
        let b = bindings();
        assert_eq!(evaluate("id - 1", &b).unwrap(), json!(6));
        assert_eq!(evaluate("id * 2", &b).unwrap(), json!(14));
        assert_eq!(
            evaluate("id / 2", &b).unwrap(),
            json!(3),
            "integer division"
        );
        assert_eq!(evaluate("id % 2", &b).unwrap(), json!(1));
        assert_eq!(evaluate("id - 1.5", &b).unwrap(), json!(5.5));
        assert!(truth("id * 2 > 6"));
        assert!(truth("id - 7 == 0"));
        // Precedence: `*` binds tighter than `+` / `-`.
        assert_eq!(evaluate("1 + 2 * 3", &b).unwrap(), json!(7));
        assert_eq!(evaluate("(1 + 2) * 3", &b).unwrap(), json!(9));
        // Unary minus still works, including on a computed value.
        assert_eq!(evaluate("-id", &b).unwrap(), json!(-7));
        assert_eq!(evaluate("-(id - 2)", &b).unwrap(), json!(-5));
        assert_eq!(evaluate("id * -1", &b).unwrap(), json!(-7));
    }

    #[test]
    fn arithmetic_on_non_numbers_is_an_eval_error() {
        let b = bindings();
        for text in ["name - 1", "id * name", "none - 1", "id / 0", "id % 0"] {
            let err = evaluate(text, &b).unwrap_err();
            assert_eq!(err.message_key, KEY_EVAL_FAILED, "{text}: {}", err.detail);
        }
    }

    #[test]
    fn other_unsupported_syntax_is_rejected() {
        for text in [
            "id == 1 ? true : false",
            "new java.util.Date()",
            "#var",
            "id in (1,2)",
            "id in",
            "list[",
            "id ==",
            "(id == 1",
            "{1, 2",
            "id in {1, 2",
            "",
        ] {
            let err = parse(text).unwrap_err();
            assert_eq!(err.message_key, KEY_UNSUPPORTED, "{text}");
        }
    }

    #[test]
    fn incomparable_ordering_is_an_eval_error_not_a_false_negative() {
        let err = compare(&Value::Bool(true), &json!(1)).unwrap_err();
        assert_eq!(err.message_key, KEY_EVAL_FAILED);
        let err = compare(&Value::String("abc".into()), &json!(2)).unwrap_err();
        assert_eq!(err.message_key, KEY_EVAL_FAILED);
    }

    #[test]
    fn numbers_and_numeric_strings_compare_numerically() {
        assert!(truth("id == '7'"));
        assert!(truth("'10' > 9"));
        assert!(truth("'10' == 10.0"));
    }

    #[test]
    fn negative_literals() {
        assert!(truth("-1 < 0"));
        assert!(truth("id > -1"));
    }

    #[test]
    fn deep_truthiness_table() {
        // 20+ evaluable cases pinned in one table.
        let cases: &[(&str, bool)] = &[
            ("true", true),
            ("false", false),
            ("null", false),
            ("1", true),
            ("0", false),
            ("'x'", true),
            ("''", true), // test semantics: empty string is non-null => true
            ("('')", true),
            ("'' == null", false),
            ("name == 'Ada'", true),
            ("name == 'ada'", false),
            ("id >= 7 and id <= 7", true),
            ("id >= 7 and id <= 6", false),
            ("active or false", true),
            ("false or false", false),
            ("not false", true),
            ("!(id == 7)", false),
            ("list.size >= 1", true),
            ("list[1] == 20 and list[0] == 10", true),
            ("user.address.city != null", true),
            ("user.address.zip == null", true),
            ("map.size > 1", true),
            ("zero == false or true", true),
            ("id != null || absent", true),
        ];
        for (text, expected) in cases {
            assert_eq!(truth(text), *expected, "case: {text}");
        }
    }
}
