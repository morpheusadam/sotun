//! Byte-level tokenizer over a `BufRead`. Holds a small window of the input plus the current token.

use std::io::{BufRead, ErrorKind};

use crate::{Dialect, Error, Options};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Word(String),
    Backtick(Vec<u8>),
    Bracket(Vec<u8>),
    /// `"..."`: a name in SQLite, a string in MySQL.
    Double(Vec<u8>),
    Str(Vec<u8>),
    /// `0x..`, `X'..'`, `b'..'`
    Blob(Vec<u8>),
    Num(String),
    Punct(u8),
}

const CHUNK: usize = 64 * 1024;

pub(crate) struct Lexer<R> {
    r: R,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
    line: u64,
    max: usize,
    backslash: Option<bool>,
    dialect: Option<Dialect>,
    /// Comments before the first token name the tool that wrote the file.
    header: bool,
}

fn err(code: &'static str) -> Error {
    Error::new(code)
}

fn truncated() -> Error {
    err("sqldump.truncated")
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'@' || b >= 0x80
}

fn hex(digits: &[u8]) -> Result<Vec<u8>, Error> {
    let nibble = |b: u8| (b as char).to_digit(16).ok_or(err("sqldump.syntax"));
    let mut out = Vec::with_capacity(digits.len().div_ceil(2));
    let odd = digits.len() % 2;
    if odd == 1 {
        out.push(nibble(digits[0])? as u8);
    }
    for pair in digits[odd..].as_chunks::<2>().0 {
        out.push((nibble(pair[0])? * 16 + nibble(pair[1])?) as u8);
    }
    Ok(out)
}

fn bits(digits: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; digits.len().div_ceil(8)];
    let len = out.len();
    for (i, d) in digits.iter().rev().enumerate() {
        match d {
            b'0' => {}
            b'1' => out[len - 1 - i / 8] |= 1 << (i % 8),
            _ => return Err(err("sqldump.syntax")),
        }
    }
    Ok(out)
}

impl<R: BufRead> Lexer<R> {
    pub fn new(r: R, opts: &Options) -> Self {
        Self {
            r,
            buf: Vec::new(),
            pos: 0,
            eof: false,
            line: 1,
            max: opts.max_statement,
            backslash: opts.backslash,
            dialect: None,
            header: true,
        }
    }

    pub fn line(&self) -> u64 {
        self.line
    }

    pub fn at_end(&mut self) -> bool {
        matches!(self.peek(0), Ok(None))
    }

    /// First evidence wins.
    pub fn hint(&mut self, dialect: Dialect) {
        self.dialect.get_or_insert(dialect);
    }

    pub fn dialect(&self) -> Option<Dialect> {
        self.dialect
    }

    fn fill(&mut self, want: usize) -> Result<(), Error> {
        while self.buf.len() - self.pos < want && !self.eof {
            if self.pos >= CHUNK {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }
            match self.r.fill_buf() {
                Ok([]) => self.eof = true,
                Ok(chunk) => {
                    let n = chunk.len().min(CHUNK);
                    self.buf.extend_from_slice(&chunk[..n]);
                    self.r.consume(n);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(err("sqldump.io")),
            }
        }
        Ok(())
    }

    fn peek(&mut self, ahead: usize) -> Result<Option<u8>, Error> {
        if self.pos + ahead >= self.buf.len() {
            self.fill(ahead + 1)?;
        }
        Ok(self.buf.get(self.pos + ahead).copied())
    }

    fn bump(&mut self) -> Result<Option<u8>, Error> {
        let b = self.peek(0)?;
        if let Some(b) = b {
            self.pos += 1;
            self.line += u64::from(b == b'\n');
        }
        Ok(b)
    }

    fn push(&self, out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
        if out.len() + bytes.len() > self.max {
            return Err(err("sqldump.too_large"));
        }
        out.extend_from_slice(bytes);
        Ok(())
    }

    /// Rejects what is plainly not a text dump and drops a UTF-8 byte order mark.
    pub fn check_magic(&mut self) -> Result<(), Error> {
        self.fill(16)?;
        let head = &self.buf[self.pos..];
        let compressed: [&[u8]; 5] = [
            b"\x1f\x8b",
            b"PK\x03\x04",
            b"\x28\xb5\x2f\xfd",
            b"BZh",
            b"\xfd7zXZ",
        ];
        if compressed.iter().any(|m| head.starts_with(m)) {
            return Err(err("sqldump.compressed"));
        }
        if head.starts_with(b"SQLite format 3\0")
            || head.starts_with(b"\xff\xfe")
            || head.starts_with(b"\xfe\xff")
        {
            return Err(err("sqldump.binary"));
        }
        if head.starts_with(b"\xef\xbb\xbf") {
            self.pos += 3;
        }
        Ok(())
    }

    /// Skips the rest of a line, returning at most its first 32 bytes.
    fn rest_of_line(&mut self) -> Result<Vec<u8>, Error> {
        let mut head = Vec::new();
        while let Some(b) = self.bump()? {
            if b == b'\n' {
                break;
            }
            if head.len() < 32 {
                head.push(b);
            }
        }
        Ok(head)
    }

    /// Called after the word `DELIMITER`: passes over everything until `DELIMITER ;`.
    pub fn delimiter_block(&mut self) -> Result<(), Error> {
        if self.rest_of_line()?.trim_ascii() == b";" {
            return Ok(());
        }
        loop {
            if self.peek(0)?.is_none() {
                return Err(truncated());
            }
            let line = self.rest_of_line()?;
            let line = line.trim_ascii();
            if line.len() > 9
                && line[..9].eq_ignore_ascii_case(b"delimiter")
                && line[9..].trim_ascii() == b";"
            {
                return Ok(());
            }
        }
    }

    fn line_comment(&mut self) -> Result<(), Error> {
        let text = self.rest_of_line()?;
        if self.header {
            let text = text.to_ascii_lowercase();
            let has = |w: &[u8]| text.windows(w.len()).any(|x| x == w);
            if has(b"mysql") || has(b"mariadb") {
                self.hint(Dialect::MySql);
            } else if has(b"sqlite") {
                self.hint(Dialect::Sqlite);
            }
        }
        Ok(())
    }

    fn block_comment(&mut self) -> Result<(), Error> {
        self.pos += 2;
        let mut star = false;
        loop {
            match self.bump()? {
                None => return Err(truncated()),
                Some(b'/') if star => return Ok(()),
                Some(b) => star = b == b'*',
            }
        }
    }

    /// The body of a quoted literal or name, after the opening quote. A doubled closing quote is
    /// one quote.
    fn quoted(&mut self, close: u8, backslash: bool) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        loop {
            if self.peek(0)?.is_none() {
                return Err(truncated());
            }
            // Copy the run of ordinary bytes in one go.
            let window = &self.buf[self.pos..];
            let n = window
                .iter()
                .position(|&b| b == close || (backslash && b == b'\\'))
                .unwrap_or(window.len());
            if n > 0 {
                if out.len() + n > self.max {
                    return Err(err("sqldump.too_large"));
                }
                let run = &self.buf[self.pos..self.pos + n];
                out.extend_from_slice(run);
                self.line += run.iter().filter(|&&b| b == b'\n').count() as u64;
                self.pos += n;
                continue;
            }
            if self.bump()? == Some(close) {
                if close != b']' && self.peek(0)? == Some(close) {
                    self.pos += 1;
                    self.push(&mut out, &[close])?;
                    continue;
                }
                return Ok(out);
            }
            let escaped = self.bump()?.ok_or_else(truncated)?;
            match escaped {
                b'n' => self.push(&mut out, b"\n")?,
                b'r' => self.push(&mut out, b"\r")?,
                b't' => self.push(&mut out, b"\t")?,
                b'b' => self.push(&mut out, b"\x08")?,
                b'0' => self.push(&mut out, b"\0")?,
                b'Z' => self.push(&mut out, b"\x1a")?,
                // MySQL keeps the backslash before the LIKE wildcards.
                b'%' | b'_' => self.push(&mut out, &[b'\\', escaped])?,
                other => self.push(&mut out, &[other])?,
            }
        }
    }

    fn string(&mut self, quote: u8) -> Result<Vec<u8>, Error> {
        self.pos += 1;
        let backslash = self
            .backslash
            .unwrap_or(self.dialect != Some(Dialect::Sqlite));
        self.quoted(quote, backslash)
    }

    /// A run of word bytes, plus `.` and an exponent sign for numbers.
    fn run(&mut self, number: bool) -> Result<String, Error> {
        let mut out = Vec::new();
        while let Some(b) = self.peek(0)? {
            let exponent_sign = number
                && matches!(b, b'+' | b'-')
                && matches!(out.last(), Some(b'e' | b'E'))
                && !out.starts_with(b"0x");
            if !(is_word_byte(b) || (number && b == b'.') || exponent_sign) {
                break;
            }
            self.push(&mut out, &[b])?;
            self.pos += 1;
        }
        String::from_utf8(out).map_err(|_| err("sqldump.utf8"))
    }

    #[allow(clippy::should_implement_trait)] // fallible, not an Iterator
    pub fn next(&mut self) -> Result<Option<Token>, Error> {
        loop {
            let Some(b) = self.peek(0)? else {
                return Ok(None);
            };
            match b {
                b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => {
                    self.bump()?;
                    continue;
                }
                b'#' => {
                    self.line_comment()?;
                    continue;
                }
                b'-' if self.peek(1)? == Some(b'-')
                    && !self.peek(2)?.is_some_and(|c| c.is_ascii_digit()) =>
                {
                    self.line_comment()?;
                    continue;
                }
                b'/' if self.peek(1)? == Some(b'*') => {
                    self.block_comment()?;
                    continue;
                }
                _ => {}
            }
            self.header = false;
            let token = match b {
                b'\'' => {
                    self.hint(Dialect::MySql);
                    Token::Str(self.string(b'\'')?)
                }
                b'"' => Token::Double(self.string(b'"')?),
                b'`' => {
                    self.hint(Dialect::MySql);
                    self.pos += 1;
                    Token::Backtick(self.quoted(b'`', false)?)
                }
                b'[' => {
                    self.pos += 1;
                    Token::Bracket(self.quoted(b']', false)?)
                }
                b'0'..=b'9' => self.number()?,
                b'.' if self.peek(1)?.is_some_and(|c| c.is_ascii_digit()) => self.number()?,
                b'x' | b'X' | b'b' | b'B' if self.peek(1)? == Some(b'\'') => {
                    self.pos += 2;
                    let digits = self.quoted(b'\'', false)?;
                    Token::Blob(if b.eq_ignore_ascii_case(&b'x') {
                        hex(&digits)?
                    } else {
                        bits(&digits)?
                    })
                }
                b if is_word_byte(b) => Token::Word(self.run(false)?),
                0..=0x1f | 0x7f => return Err(err("sqldump.binary")),
                b => {
                    self.pos += 1;
                    Token::Punct(b)
                }
            };
            return Ok(Some(token));
        }
    }

    fn number(&mut self) -> Result<Token, Error> {
        let n = self.run(true)?;
        match n.strip_prefix("0x") {
            Some(digits) => Ok(Token::Blob(hex(digits.as_bytes())?)),
            None => Ok(Token::Num(n)),
        }
    }
}
