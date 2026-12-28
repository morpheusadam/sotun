//! Streaming reader for SQL dump files (MySQL/MariaDB and SQLite). The file is read as data:
//! nothing is ever executed. Input is untrusted.
//!
//! [`read`] calls a [`Visitor`] once per `CREATE TABLE` and once per inserted row. Rows of a
//! multi-row `INSERT` are handed out one at a time, so memory stays bounded by
//! [`Options::max_statement`], not by the file size.
//!
//! Rows are delivered while the file is still being read: a caller keeps them only when [`read`]
//! returns `Ok` (stage them in a transaction). A file that stops inside a statement, a comment, a
//! transaction or a `LOCK TABLES` section is `sqldump.truncated`. A file cut exactly between two
//! statements outside those cannot be told apart from a complete one.
//!
//! Comments, `/*! ... */` included, are ignored. `SET`, `DROP`, `ALTER`, views, triggers,
//! `DELIMITER` blocks and other statements without rows are skipped and counted.

#![forbid(unsafe_code)]

mod lex;

use std::collections::HashMap;
use std::io::BufRead;

use lex::{Lexer, Token};

/// One value of a row. Numbers stay as written (no floats).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Num(String),
    Text(String),
    Bytes(Vec<u8>),
}

/// A table as declared by `CREATE TABLE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Is `\` an escape inside strings? `None` detects it from what precedes the first string
    /// (MySQL: yes, SQLite: no). Force it for SQLite dumps written with MySQL escaping.
    pub backslash: Option<bool>,
    /// Most bytes held at once: one literal, one row, or all table definitions.
    pub max_statement: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backslash: None,
            max_statement: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    MySql,
    Sqlite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// `CREATE TABLE` statements read.
    pub tables: u64,
    pub rows: u64,
    /// Statements passed over.
    pub skipped: u64,
    pub dialect: Dialect,
}

/// What went wrong and where. `code` is stable: `sqldump.io`, `.empty`, `.not_sql`, `.binary`,
/// `.compressed`, `.truncated`, `.syntax`, `.utf8`, `.too_large`, `.unknown_columns`,
/// `.column_count`, `.unsupported`. A [`Visitor`] may use its own codes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {code}")]
pub struct Error {
    /// 1-based line; 0 until the reader fills it in for a visitor's error.
    pub line: u64,
    pub code: &'static str,
}

impl Error {
    /// An error for a [`Visitor`] to stop the read with.
    pub fn new(code: &'static str) -> Self {
        Self { line: 0, code }
    }
}

impl From<Error> for sotun_types::Error {
    fn from(e: Error) -> Self {
        sotun_types::Error::unprocessable(e.code).detail(format!("line {}", e.line))
    }
}

pub trait Visitor {
    fn table(&mut self, _table: &Table) -> Result<(), Error> {
        Ok(())
    }
    /// `values` is in the order of `columns` and has the same length.
    fn row(&mut self, table: &str, columns: &[String], values: Vec<Value>) -> Result<(), Error>;
}

/// Reads a whole dump.
pub fn read<R: BufRead>(r: R, opts: &Options, v: &mut dyn Visitor) -> Result<Summary, Error> {
    let mut p = Parser {
        lex: Lexer::new(r, opts),
        max: opts.max_statement,
        v,
        tables: HashMap::new(),
        schema_bytes: 0,
        summary: Summary {
            tables: 0,
            rows: 0,
            skipped: 0,
            dialect: Dialect::MySql,
        },
        in_transaction: false,
        locked: false,
    };
    match p.run() {
        Ok(()) => Ok(p.summary),
        Err(mut e) => {
            if e.line == 0 {
                e.line = p.lex.line();
            }
            // A statement cut in the middle of a word looks like bad syntax.
            if matches!(e.code, "sqldump.syntax" | "sqldump.unsupported") && p.lex.at_end() {
                e.code = "sqldump.truncated";
            }
            Err(e)
        }
    }
}

struct Parser<'a, R> {
    lex: Lexer<R>,
    max: usize,
    v: &'a mut dyn Visitor,
    tables: HashMap<String, Vec<String>>,
    schema_bytes: usize,
    summary: Summary,
    in_transaction: bool,
    locked: bool,
}

/// First words a file may start with to be taken for SQL at all.
const VERBS: &[&str] = &[
    "alter",
    "analyze",
    "begin",
    "commit",
    "create",
    "delete",
    "delimiter",
    "drop",
    "grant",
    "insert",
    "lock",
    "pragma",
    "replace",
    "select",
    "set",
    "start",
    "truncate",
    "unlock",
    "update",
    "use",
    "vacuum",
];

fn is_word(t: &Token, word: &str) -> bool {
    matches!(t, Token::Word(w) if w.eq_ignore_ascii_case(word))
}

fn utf8(bytes: Vec<u8>) -> Result<String, Error> {
    String::from_utf8(bytes).map_err(|_| Error::new("sqldump.utf8"))
}

fn syntax() -> Error {
    Error::new("sqldump.syntax")
}

fn unsupported() -> Error {
    Error::new("sqldump.unsupported")
}

impl<R: BufRead> Parser<'_, R> {
    fn run(&mut self) -> Result<(), Error> {
        self.lex.check_magic()?;
        let mut first = true;
        while let Some(token) = self.lex.next()? {
            let word = match token {
                Token::Punct(b';') => continue,
                Token::Word(w) => w.to_ascii_lowercase(),
                _ if first => return Err(Error::new("sqldump.not_sql")),
                _ => return Err(syntax()),
            };
            if first && !VERBS.contains(&word.as_str()) {
                return Err(Error::new("sqldump.not_sql"));
            }
            first = false;
            self.statement(&word)?;
        }
        if first {
            return Err(Error::new("sqldump.empty"));
        }
        if self.in_transaction || self.locked {
            return Err(Error::new("sqldump.truncated"));
        }
        self.summary.dialect = self.lex.dialect().unwrap_or(Dialect::MySql);
        Ok(())
    }

    fn statement(&mut self, verb: &str) -> Result<(), Error> {
        match verb {
            "insert" | "replace" => return self.insert(),
            "create" => return self.create(),
            "delimiter" => {
                self.summary.skipped += 1;
                return self.lex.delimiter_block();
            }
            // Not a dump we understand; passing over it would lose rows silently.
            "copy" | "load" => return Err(unsupported()),
            // `sqlite3 .dump` ends like this when it failed half way.
            "rollback" => return Err(Error::new("sqldump.truncated")),
            "pragma" => self.lex.hint(Dialect::Sqlite),
            "set" => self.lex.hint(Dialect::MySql),
            "start" => {
                self.lex.hint(Dialect::MySql);
                self.in_transaction = true;
            }
            "begin" => self.in_transaction = true,
            "commit" | "end" => self.in_transaction = false,
            "lock" => self.locked = true,
            "unlock" => self.locked = false,
            _ => {}
        }
        self.summary.skipped += 1;
        if verb == "begin" {
            let t = self.need()?;
            if is_word(&t, "transaction") {
                self.lex.hint(Dialect::Sqlite);
            }
            return self.finish(t);
        }
        let t = self.need()?;
        self.finish(t)
    }

    /// The next token inside a statement.
    fn need(&mut self) -> Result<Token, Error> {
        self.lex
            .next()?
            .ok_or_else(|| Error::new("sqldump.truncated"))
    }

    fn expect(&mut self, punct: u8) -> Result<(), Error> {
        match self.need()? {
            Token::Punct(p) if p == punct => Ok(()),
            _ => Err(syntax()),
        }
    }

    /// Discards tokens up to and including the `;`, starting with `t`.
    fn finish(&mut self, mut t: Token) -> Result<(), Error> {
        while t != Token::Punct(b';') {
            t = self.need()?;
        }
        Ok(())
    }

    fn name_of(&mut self, t: Token) -> Result<String, Error> {
        match t {
            Token::Word(w) => Ok(w),
            Token::Backtick(n) | Token::Str(n) => utf8(n),
            Token::Bracket(n) | Token::Double(n) => {
                self.lex.hint(Dialect::Sqlite);
                utf8(n)
            }
            _ => Err(syntax()),
        }
    }

    /// `[db.]name`, starting with `t`; returns the name and the token after it.
    fn qualified(&mut self, t: Token) -> Result<(String, Token), Error> {
        let mut name = self.name_of(t)?;
        let mut next = self.need()?;
        if next == Token::Punct(b'.') {
            let t = self.need()?;
            name = self.name_of(t)?;
            next = self.need()?;
        }
        Ok((name, next))
    }

    fn create(&mut self) -> Result<(), Error> {
        let mut t = self.need()?;
        while is_word(&t, "temp") || is_word(&t, "temporary") {
            t = self.need()?;
        }
        if !is_word(&t, "table") {
            self.summary.skipped += 1;
            return self.skip_create(t);
        }
        t = self.need()?;
        while is_word(&t, "if") || is_word(&t, "not") || is_word(&t, "exists") {
            t = self.need()?;
        }
        let (name, next) = self.qualified(t)?;
        if next != Token::Punct(b'(') {
            // CREATE TABLE ... LIKE / AS SELECT
            self.summary.skipped += 1;
            return self.finish(next);
        }
        let columns = self.columns()?;
        // Table options (ENGINE=, WITHOUT ROWID, ...).
        loop {
            match self.need()? {
                Token::Punct(b';') => break,
                t if is_word(&t, "engine") => self.lex.hint(Dialect::MySql),
                _ => {}
            }
        }
        self.schema_bytes += name.len() + columns.iter().map(|c| c.len() + 32).sum::<usize>() + 64;
        if self.schema_bytes > self.max {
            return Err(Error::new("sqldump.too_large"));
        }
        let table = Table { name, columns };
        self.v.table(&table)?;
        self.tables.insert(table.name, table.columns);
        self.summary.tables += 1;
        Ok(())
    }

    /// A `CREATE` that is not a table. A trigger body holds `;` between `BEGIN` and `END`.
    fn skip_create(&mut self, mut t: Token) -> Result<(), Error> {
        let mut trigger = false;
        let mut depth = 0u64;
        loop {
            if t == Token::Punct(b';') && depth == 0 {
                return Ok(());
            }
            if is_word(&t, "trigger") {
                trigger = true;
            } else if trigger && (is_word(&t, "begin") || is_word(&t, "case")) {
                depth += 1;
            } else if trigger && is_word(&t, "end") {
                depth = depth.saturating_sub(1);
            }
            t = self.need()?;
        }
    }

    /// Column names, after the opening `(` of `CREATE TABLE`, through the closing `)`.
    fn columns(&mut self) -> Result<Vec<String>, Error> {
        let mut columns = Vec::new();
        let mut bytes = 0;
        loop {
            let t = self.need()?;
            // SQLite has no inline KEY/INDEX, so there those are ordinary column names.
            let mysql = self.lex.dialect() != Some(Dialect::Sqlite);
            let constraint = matches!(&t, Token::Word(w) if {
                let w = w.to_ascii_lowercase();
                matches!(w.as_str(), "primary" | "unique" | "constraint" | "foreign" | "check")
                    || (mysql && matches!(w.as_str(), "key" | "index" | "fulltext" | "spatial"))
            });
            let mut depth = 0u64;
            let mut t = if constraint {
                t
            } else {
                let name = self.name_of(t)?;
                bytes += name.len() + 32;
                if bytes > self.max {
                    return Err(Error::new("sqldump.too_large"));
                }
                columns.push(name);
                self.need()?
            };
            loop {
                match t {
                    Token::Punct(b'(') => depth += 1,
                    Token::Punct(b')') if depth == 0 => return Ok(columns),
                    Token::Punct(b')') => depth -= 1,
                    Token::Punct(b',') if depth == 0 => break,
                    Token::Punct(b';') => return Err(syntax()),
                    _ => {}
                }
                t = self.need()?;
            }
        }
    }

    fn insert(&mut self) -> Result<(), Error> {
        let mut t = self.need()?;
        while [
            "low_priority",
            "delayed",
            "high_priority",
            "ignore",
            "or",
            "replace",
            "rollback",
            "abort",
            "fail",
            "into",
        ]
        .iter()
        .any(|w| is_word(&t, w))
        {
            t = self.need()?;
        }
        let (table, mut t) = self.qualified(t)?;
        // SQLite's own bookkeeping (sqlite_sequence, ...) is not application data.
        if table.to_ascii_lowercase().starts_with("sqlite_") {
            self.lex.hint(Dialect::Sqlite);
            self.summary.skipped += 1;
            return self.finish(t);
        }
        let columns = if t == Token::Punct(b'(') {
            let mut columns = Vec::new();
            let mut bytes = 0;
            loop {
                let c = self.need()?;
                let c = self.name_of(c)?;
                bytes += c.len() + 32;
                if bytes > self.max {
                    return Err(Error::new("sqldump.too_large"));
                }
                columns.push(c);
                match self.need()? {
                    Token::Punct(b',') => {}
                    Token::Punct(b')') => break,
                    _ => return Err(syntax()),
                }
            }
            t = self.need()?;
            columns
        } else {
            match self.tables.get(&table) {
                Some(c) => c.clone(),
                None if is_word(&t, "values") || is_word(&t, "value") => {
                    return Err(Error::new("sqldump.unknown_columns"));
                }
                None => return Err(unsupported()),
            }
        };
        if !is_word(&t, "values") && !is_word(&t, "value") {
            // INSERT ... SELECT / SET
            return Err(unsupported());
        }
        loop {
            self.expect(b'(')?;
            let values = self.row(columns.len())?;
            self.v.row(&table, &columns, values)?;
            self.summary.rows += 1;
            match self.need()? {
                Token::Punct(b',') => {}
                Token::Punct(b';') => return Ok(()),
                // ON DUPLICATE KEY UPDATE, ON CONFLICT, AS alias
                t if is_word(&t, "on") || is_word(&t, "as") => return self.finish(t),
                _ => return Err(syntax()),
            }
        }
    }

    /// The values of one row, after its `(`, through its `)`.
    fn row(&mut self, width: usize) -> Result<Vec<Value>, Error> {
        let mut values = Vec::new();
        let mut bytes = 0;
        loop {
            let value = self.value()?;
            bytes += 32
                + match &value {
                    Value::Null => 0,
                    Value::Num(s) | Value::Text(s) => s.len(),
                    Value::Bytes(b) => b.len(),
                };
            if bytes > self.max {
                return Err(Error::new("sqldump.too_large"));
            }
            if values.len() == width {
                return Err(Error::new("sqldump.column_count"));
            }
            values.push(value);
            match self.need()? {
                Token::Punct(b',') => {}
                Token::Punct(b')') => break,
                _ => return Err(syntax()),
            }
        }
        if values.len() != width {
            return Err(Error::new("sqldump.column_count"));
        }
        Ok(values)
    }

    /// One literal. `replace(x,'..',char(n))`, which `sqlite3 .dump` writes for line breaks, is
    /// unwound with a counter, not recursion.
    fn value(&mut self) -> Result<Value, Error> {
        let mut t = self.need()?;
        let mut depth = 0;
        while is_word(&t, "replace") {
            self.expect(b'(')?;
            depth += 1;
            if depth > 4 {
                return Err(unsupported());
            }
            t = self.need()?;
        }
        let mut value = self.literal(t)?;
        for _ in 0..depth {
            self.expect(b',')?;
            let Token::Str(from) = self.need()? else {
                return Err(unsupported());
            };
            let from = utf8(from)?;
            self.expect(b',')?;
            if !is_word(&self.need()?, "char") {
                return Err(unsupported());
            }
            self.expect(b'(')?;
            let Token::Num(code) = self.need()? else {
                return Err(unsupported());
            };
            let to = code
                .parse()
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(unsupported)?;
            self.expect(b')')?;
            self.expect(b')')?;
            let Value::Text(text) = value else {
                return Err(unsupported());
            };
            if from.is_empty() {
                return Err(unsupported());
            }
            // Bounded: the input is below max and each of at most 4 rounds grows it at most 4x.
            let text = text.replace(&from, to.encode_utf8(&mut [0; 4]));
            if text.len() > self.max {
                return Err(Error::new("sqldump.too_large"));
            }
            value = Value::Text(text);
        }
        Ok(value)
    }

    fn literal(&mut self, t: Token) -> Result<Value, Error> {
        Ok(match t {
            Token::Num(n) => Value::Num(n),
            Token::Str(s) | Token::Double(s) => Value::Text(utf8(s)?),
            Token::Blob(b) => Value::Bytes(b),
            Token::Punct(sign @ (b'-' | b'+')) => match self.need()? {
                Token::Num(n) if sign == b'-' => Value::Num(format!("-{n}")),
                Token::Num(n) => Value::Num(n),
                _ => return Err(syntax()),
            },
            Token::Word(w) => {
                let w = w.to_ascii_lowercase();
                match w.as_str() {
                    "null" => Value::Null,
                    "true" => Value::Num("1".into()),
                    "false" => Value::Num("0".into()),
                    "unistr" => {
                        self.expect(b'(')?;
                        let Token::Str(s) = self.need()? else {
                            return Err(unsupported());
                        };
                        self.expect(b')')?;
                        Value::Text(unistr(&utf8(s)?).ok_or_else(syntax)?)
                    }
                    // Charset introducers: _binary'..', _utf8mb4 '..', N'..'
                    w if w == "n" || w.starts_with('_') => match self.need()? {
                        Token::Str(s) | Token::Double(s) if w == "_binary" => Value::Bytes(s),
                        Token::Str(s) | Token::Double(s) => Value::Text(utf8(s)?),
                        Token::Blob(b) => Value::Bytes(b),
                        _ => return Err(syntax()),
                    },
                    _ => return Err(unsupported()),
                }
            }
            _ => return Err(syntax()),
        })
    }
}

/// SQLite `unistr()`: `\\`, `\XXXX`, `\uXXXX`, `\+XXXXXX`, `\UXXXXXXXX`.
fn unistr(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let digits = match chars.peek()? {
            '\\' => {
                chars.next();
                out.push('\\');
                continue;
            }
            'u' => 4,
            '+' => 6,
            'U' => 8,
            _ => 0,
        };
        let digits = if digits == 0 {
            4
        } else {
            chars.next();
            digits
        };
        let mut n = 0u32;
        for _ in 0..digits {
            n = n * 16 + chars.next()?.to_digit(16)?;
        }
        out.push(char::from_u32(n)?);
    }
    Some(out)
}
