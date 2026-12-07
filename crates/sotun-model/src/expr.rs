//! The expression language of computed fields and workflow `set` values.
//!
//! ```text
//! compute: "round(quantity * unit_price * (1 - discount / 100), 2)"
//! compute: "if(status == 'won', amount, 0)"
//! compute: "days_between(created_at, today())"
//! ```
//!
//! * Numbers are decimals (`rust_decimal`), never floats. Literals: `12`, `0.15`, `'text'` or
//!   `"text"`, `true`, `false`, `null`. Identifiers are field keys (or system columns).
//! * Operators, loosest to tightest: `or ||`, `and &&`, `not !`, `== != < <= > >=`, `+ -`,
//!   `* / %`, unary `-`.
//! * `null` propagates through arithmetic; ordering comparisons with `null` are unknown, which
//!   `if`, `and`, `or` and `not` treat as false. Division by zero is `null`. `==`/`!=` compare
//!   with `null` normally (`x == null` tests for a missing value).
//! * Dates: `date + days`, `date - days` and `date - date` (days) work; `today()` is the current
//!   UTC date, `now()` the current UTC time.
//! * Functions: `round(x, n)` `floor` `ceil` `abs` `min(a, b, ..)` `max` `coalesce(a, b, ..)`
//!   `if(cond, a, b)` `concat(a, b, ..)` `len` `upper` `lower` `trim` `today()` `now()` `user()`
//!   `days_between(a, b)` `year` `month` `day`.
//!
//! An expression is parsed once ([`Expr::parse`]), type-checked against its model
//! ([`Expr::infer`], used by the validator) and evaluated against a record ([`Expr::eval`]).

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Map, Value};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime, Time};

use crate::types::{FieldDef, FieldType, ModelDef, system_column_type};

/// Longest expression accepted (characters). Keeps definitions readable and parsing bounded.
pub const MAX_EXPR_LEN: usize = 2000;
const MAX_DEPTH: usize = 64;

// ------------------------------------------------------------------------------------ values

/// A value during evaluation.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Num(Decimal),
    Str(String),
    Date(Date),
    Time(OffsetDateTime),
}

/// Static type of an expression (what the validator reasons about).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Num,
    Bool,
    Str,
    Date,
    Time,
    /// The literal `null`: fits any type.
    Null,
}

impl Ty {
    pub fn name(self) -> &'static str {
        match self {
            Ty::Num => "number",
            Ty::Bool => "bool",
            Ty::Str => "text",
            Ty::Date => "date",
            Ty::Time => "datetime",
            Ty::Null => "null",
        }
    }
}

/// Parse or type error with the character offset it was found at.
#[derive(Debug, Clone, PartialEq)]
pub struct ExprError {
    pub pos: usize,
    pub msg: String,
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at character {})", self.msg, self.pos + 1)
    }
}

impl std::error::Error for ExprError {}

fn err<T>(pos: usize, msg: impl Into<String>) -> Result<T, ExprError> {
    Err(ExprError {
        pos,
        msg: msg.into(),
    })
}

/// Evaluation could not run because a field the expression reads is not in the record (it was
/// masked or not requested). Callers leave the computed field out.
#[derive(Debug, Clone, PartialEq)]
pub struct Missing(pub String);

/// Everything an expression can read.
pub struct EvalCtx<'a> {
    pub rec: &'a Map<String, Value>,
    pub model: &'a ModelDef,
    /// `user()`: the caller's user id.
    pub user: Option<&'a str>,
    pub now: OffsetDateTime,
}

// ------------------------------------------------------------------------------------- AST

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bin {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Func {
    Round,
    Floor,
    Ceil,
    Abs,
    Min,
    Max,
    Coalesce,
    If,
    Concat,
    Len,
    Upper,
    Lower,
    Trim,
    Today,
    Now,
    User,
    DaysBetween,
    Year,
    Month,
    Day,
}

/// `(name, func, min args, max args)`.
const FUNCS: &[(&str, Func, usize, usize)] = &[
    ("round", Func::Round, 1, 2),
    ("floor", Func::Floor, 1, 1),
    ("ceil", Func::Ceil, 1, 1),
    ("abs", Func::Abs, 1, 1),
    ("min", Func::Min, 2, 16),
    ("max", Func::Max, 2, 16),
    ("coalesce", Func::Coalesce, 1, 16),
    ("if", Func::If, 3, 3),
    ("concat", Func::Concat, 1, 16),
    ("len", Func::Len, 1, 1),
    ("upper", Func::Upper, 1, 1),
    ("lower", Func::Lower, 1, 1),
    ("trim", Func::Trim, 1, 1),
    ("today", Func::Today, 0, 0),
    ("now", Func::Now, 0, 0),
    ("user", Func::User, 0, 0),
    ("days_between", Func::DaysBetween, 2, 2),
    ("year", Func::Year, 1, 1),
    ("month", Func::Month, 1, 1),
    ("day", Func::Day, 1, 1),
];

/// Names of the built-in functions (for "did you mean" hints and docs).
pub fn function_names() -> Vec<&'static str> {
    FUNCS.iter().map(|f| f.0).collect()
}

#[derive(Debug, Clone)]
enum Node {
    Lit(Val),
    Field(String, usize),
    Neg(Box<Node>, usize),
    Not(Box<Node>),
    Bin(Bin, Box<Node>, Box<Node>, usize),
    Call(Func, Vec<Node>, usize),
}

/// A parsed expression.
#[derive(Debug, Clone)]
pub struct Expr {
    src: String,
    root: Node,
    refs: Vec<String>,
    uses_now: bool,
}

// ----------------------------------------------------------------------------------- lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(Decimal),
    Str(String),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
    End,
}

fn lex(src: &str) -> Result<Vec<(Tok, usize)>, ExprError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let at = i;
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit()
            || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            let mut j = i;
            let mut dots = 0;
            while j < chars.len()
                && (chars[j].is_ascii_digit()
                    || (chars[j] == '.'
                        && dots == 0
                        && chars.get(j + 1).is_some_and(|d| d.is_ascii_digit())))
            {
                if chars[j] == '.' {
                    dots += 1;
                }
                j += 1;
            }
            let text: String = chars[i..j].iter().collect();
            match Decimal::from_str(&text) {
                Ok(d) => out.push((Tok::Num(d), at)),
                Err(_) => return err(at, format!("`{text}` is not a valid number")),
            }
            i = j;
        } else if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            out.push((Tok::Ident(chars[i..j].iter().collect()), at));
            i = j;
        } else if c == '\'' || c == '"' {
            let mut j = i + 1;
            let mut s = String::new();
            let mut closed = false;
            while j < chars.len() {
                let d = chars[j];
                if d == '\\' && j + 1 < chars.len() {
                    s.push(chars[j + 1]);
                    j += 2;
                } else if d == c {
                    closed = true;
                    j += 1;
                    break;
                } else {
                    s.push(d);
                    j += 1;
                }
            }
            if !closed {
                return err(at, "the text literal is not closed");
            }
            out.push((Tok::Str(s), at));
            i = j;
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let op = match two.as_str() {
                "==" => Some(("==", 2)),
                "!=" => Some(("!=", 2)),
                "<=" => Some(("<=", 2)),
                ">=" => Some((">=", 2)),
                "&&" => Some(("&&", 2)),
                "||" => Some(("||", 2)),
                _ => None,
            };
            if let Some((o, n)) = op {
                out.push((Tok::Op(o), at));
                i += n;
                continue;
            }
            let t = match c {
                '+' => Tok::Op("+"),
                '-' => Tok::Op("-"),
                '*' => Tok::Op("*"),
                '/' => Tok::Op("/"),
                '%' => Tok::Op("%"),
                '<' => Tok::Op("<"),
                '>' => Tok::Op(">"),
                '!' => Tok::Op("!"),
                '(' => Tok::LParen,
                ')' => Tok::RParen,
                ',' => Tok::Comma,
                '=' => return err(at, "use `==` to compare"),
                other => return err(at, format!("unexpected character `{other}`")),
            };
            out.push((t, at));
            i += 1;
        }
    }
    out.push((Tok::End, chars.len()));
    Ok(out)
}

// ---------------------------------------------------------------------------------- parser

struct Parser {
    toks: Vec<(Tok, usize)>,
    i: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].0
    }
    fn pos(&self) -> usize {
        self.toks[self.i].1
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.i].0.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == w)
    }
    fn is_op(&self, o: &str) -> bool {
        matches!(self.peek(), Tok::Op(s) if *s == o)
    }

    fn enter(&mut self) -> Result<(), ExprError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            err(self.pos(), "the expression is nested too deeply")
        } else {
            Ok(())
        }
    }

    fn or(&mut self) -> Result<Node, ExprError> {
        let mut l = self.and()?;
        while self.is_word("or") || self.is_op("||") {
            let at = self.pos();
            self.bump();
            let r = self.and()?;
            l = Node::Bin(Bin::Or, Box::new(l), Box::new(r), at);
        }
        Ok(l)
    }

    fn and(&mut self) -> Result<Node, ExprError> {
        let mut l = self.not()?;
        while self.is_word("and") || self.is_op("&&") {
            let at = self.pos();
            self.bump();
            let r = self.not()?;
            l = Node::Bin(Bin::And, Box::new(l), Box::new(r), at);
        }
        Ok(l)
    }

    fn not(&mut self) -> Result<Node, ExprError> {
        if self.is_word("not") || self.is_op("!") {
            self.enter()?;
            self.bump();
            let n = self.not()?;
            self.depth -= 1;
            return Ok(Node::Not(Box::new(n)));
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Result<Node, ExprError> {
        let l = self.add()?;
        let op = match self.peek() {
            Tok::Op("==") => Bin::Eq,
            Tok::Op("!=") => Bin::Ne,
            Tok::Op("<") => Bin::Lt,
            Tok::Op("<=") => Bin::Lte,
            Tok::Op(">") => Bin::Gt,
            Tok::Op(">=") => Bin::Gte,
            _ => return Ok(l),
        };
        let at = self.pos();
        self.bump();
        let r = self.add()?;
        if matches!(self.peek(), Tok::Op("==" | "!=" | "<" | "<=" | ">" | ">=")) {
            return err(
                self.pos(),
                "comparisons cannot be chained; join them with `and`",
            );
        }
        Ok(Node::Bin(op, Box::new(l), Box::new(r), at))
    }

    fn add(&mut self) -> Result<Node, ExprError> {
        let mut l = self.mul()?;
        loop {
            let op = match self.peek() {
                Tok::Op("+") => Bin::Add,
                Tok::Op("-") => Bin::Sub,
                _ => return Ok(l),
            };
            let at = self.pos();
            self.bump();
            let r = self.mul()?;
            l = Node::Bin(op, Box::new(l), Box::new(r), at);
        }
    }

    fn mul(&mut self) -> Result<Node, ExprError> {
        let mut l = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Op("*") => Bin::Mul,
                Tok::Op("/") => Bin::Div,
                Tok::Op("%") => Bin::Rem,
                _ => return Ok(l),
            };
            let at = self.pos();
            self.bump();
            let r = self.unary()?;
            l = Node::Bin(op, Box::new(l), Box::new(r), at);
        }
    }

    fn unary(&mut self) -> Result<Node, ExprError> {
        if self.is_op("-") {
            let at = self.pos();
            self.enter()?;
            self.bump();
            let n = self.unary()?;
            self.depth -= 1;
            return Ok(Node::Neg(Box::new(n), at));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Node, ExprError> {
        let at = self.pos();
        match self.bump() {
            Tok::Num(d) => Ok(Node::Lit(Val::Num(d))),
            Tok::Str(s) => Ok(Node::Lit(Val::Str(s))),
            Tok::LParen => {
                self.enter()?;
                let n = self.or()?;
                self.depth -= 1;
                if *self.peek() != Tok::RParen {
                    return err(self.pos(), "expected `)`");
                }
                self.bump();
                Ok(n)
            }
            Tok::Ident(name) => match name.as_str() {
                "true" => Ok(Node::Lit(Val::Bool(true))),
                "false" => Ok(Node::Lit(Val::Bool(false))),
                "null" => Ok(Node::Lit(Val::Null)),
                "and" | "or" | "not" => {
                    err(at, format!("`{name}` is an operator and needs operands"))
                }
                _ if *self.peek() == Tok::LParen => self.call(name, at),
                _ => Ok(Node::Field(name, at)),
            },
            Tok::End => err(at, "the expression ends too early"),
            Tok::RParen => err(at, "unexpected `)`"),
            Tok::Comma => err(at, "unexpected `,`"),
            Tok::Op(o) => err(at, format!("unexpected `{o}`")),
        }
    }

    fn call(&mut self, name: String, at: usize) -> Result<Node, ExprError> {
        let Some(&(_, func, min, max)) = FUNCS.iter().find(|f| f.0 == name) else {
            let names = function_names();
            let hint = crate::util::suggest(&name, names.iter().copied())
                .map(|s| format!("; did you mean `{s}`?"))
                .unwrap_or_default();
            return err(at, format!("unknown function `{name}`{hint}"));
        };
        self.bump(); // (
        self.enter()?;
        let mut args = vec![];
        if *self.peek() != Tok::RParen {
            loop {
                args.push(self.or()?);
                match self.peek() {
                    Tok::Comma => {
                        self.bump();
                    }
                    Tok::RParen => break,
                    _ => return err(self.pos(), "expected `,` or `)`"),
                }
            }
        }
        self.depth -= 1;
        self.bump(); // )
        if args.len() < min || args.len() > max {
            let want = if min == max {
                format!("{min}")
            } else {
                format!("{min} to {max}")
            };
            return err(
                at,
                format!("`{name}` takes {want} argument(s), got {}", args.len()),
            );
        }
        Ok(Node::Call(func, args, at))
    }
}

fn collect(n: &Node, refs: &mut Vec<String>, now: &mut bool) {
    match n {
        Node::Lit(_) => {}
        Node::Field(f, _) => {
            if !refs.contains(f) {
                refs.push(f.clone());
            }
        }
        Node::Neg(a, _) | Node::Not(a) => collect(a, refs, now),
        Node::Bin(_, a, b, _) => {
            collect(a, refs, now);
            collect(b, refs, now);
        }
        Node::Call(f, args, _) => {
            if matches!(f, Func::Today | Func::Now | Func::User) {
                *now = true;
            }
            for a in args {
                collect(a, refs, now);
            }
        }
    }
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr, ExprError> {
        if src.chars().count() > MAX_EXPR_LEN {
            return err(
                0,
                format!("the expression is longer than {MAX_EXPR_LEN} characters"),
            );
        }
        let mut p = Parser {
            toks: lex(src)?,
            i: 0,
            depth: 0,
        };
        let root = p.or()?;
        if *p.peek() != Tok::End {
            return err(p.pos(), "unexpected text after the end of the expression");
        }
        let mut refs = vec![];
        let mut uses_now = false;
        collect(&root, &mut refs, &mut uses_now);
        Ok(Expr {
            src: src.to_string(),
            root,
            refs,
            uses_now,
        })
    }

    pub fn source(&self) -> &str {
        &self.src
    }

    /// Field keys (and system columns) the expression reads, in order of first use.
    pub fn refs(&self) -> &[String] {
        &self.refs
    }

    /// True when the value depends on the clock (`today()` or `now()`), so it cannot be stored.
    pub fn uses_now(&self) -> bool {
        self.uses_now
    }

    // ------------------------------------------------------------------- static typing

    /// Type-check against `model` and return the result type.
    pub fn infer(&self, model: &ModelDef) -> Result<Ty, ExprError> {
        infer(&self.root, model)
    }

    // ------------------------------------------------------------------- evaluation

    /// Evaluate to a [`Val`]. `Err(Missing)` when a field the expression reads is not in the record.
    pub fn eval(&self, cx: &EvalCtx) -> Result<Val, Missing> {
        eval(&self.root, cx)
    }

    /// Evaluate and convert to the JSON a field of type `field` stores.
    pub fn eval_for(&self, cx: &EvalCtx, field: &FieldDef) -> Result<Value, Missing> {
        Ok(to_json(&self.eval(cx)?, field))
    }
}

// ------------------------------------------------------------------------- field types

/// Static type of a field as an expression sees it.
pub fn field_ty(model: &ModelDef, name: &str) -> Result<Ty, String> {
    let ty = match system_column_type(name) {
        Some(t) => t,
        None => match model.fields.get(name) {
            Some(f) => f.ty,
            None => {
                let known: Vec<&str> = model
                    .fields
                    .keys()
                    .map(|s| s.as_str())
                    .chain(crate::types::RESERVED.iter().copied())
                    .collect();
                let hint = crate::util::suggest(name, known.iter().copied())
                    .map(|s| format!("; did you mean `{s}`?"))
                    .unwrap_or_default();
                return Err(format!("the model has no field `{name}`{hint}"));
            }
        },
    };
    Ok(match ty {
        FieldType::Int | FieldType::Decimal | FieldType::Money => Ty::Num,
        FieldType::Bool => Ty::Bool,
        FieldType::Date => Ty::Date,
        FieldType::Datetime => Ty::Time,
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url
        | FieldType::Enum
        | FieldType::Ref => Ty::Str,
        FieldType::Json | FieldType::File | FieldType::One2many | FieldType::Many2many => {
            return Err(format!(
                "`{name}` is {} and cannot be used in an expression",
                ty.as_str()
            ));
        }
    })
}

/// Can a field of type `field` hold a value of expression type `ty`?
pub fn assignable(field: FieldType, ty: Ty) -> bool {
    if ty == Ty::Null {
        return true;
    }
    match field {
        FieldType::Int | FieldType::Decimal | FieldType::Money => ty == Ty::Num,
        FieldType::Bool => ty == Ty::Bool,
        FieldType::Date => matches!(ty, Ty::Date | Ty::Time),
        FieldType::Datetime => matches!(ty, Ty::Date | Ty::Time),
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url
        | FieldType::Enum => ty == Ty::Str,
        _ => false,
    }
}

fn infer(n: &Node, m: &ModelDef) -> Result<Ty, ExprError> {
    match n {
        Node::Lit(v) => Ok(match v {
            Val::Null => Ty::Null,
            Val::Bool(_) => Ty::Bool,
            Val::Num(_) => Ty::Num,
            Val::Str(_) => Ty::Str,
            Val::Date(_) => Ty::Date,
            Val::Time(_) => Ty::Time,
        }),
        Node::Field(f, at) => field_ty(m, f).map_err(|e| ExprError { pos: *at, msg: e }),
        Node::Neg(a, at) => expect(infer(a, m)?, &[Ty::Num], *at, "`-`").map(|_| Ty::Num),
        Node::Not(a) => {
            let t = infer(a, m)?;
            expect(t, &[Ty::Bool], 0, "`not`").map(|_| Ty::Bool)
        }
        Node::Bin(op, a, b, at) => {
            let (ta, tb) = (infer(a, m)?, infer(b, m)?);
            match op {
                Bin::Or | Bin::And => {
                    expect(ta, &[Ty::Bool], *at, "`and`/`or`")?;
                    expect(tb, &[Ty::Bool], *at, "`and`/`or`")?;
                    Ok(Ty::Bool)
                }
                Bin::Eq | Bin::Ne | Bin::Lt | Bin::Lte | Bin::Gt | Bin::Gte => {
                    if !comparable(ta, tb) {
                        return err(
                            *at,
                            format!("cannot compare {} with {}", ta.name(), tb.name()),
                        );
                    }
                    if !matches!(op, Bin::Eq | Bin::Ne) && (ta == Ty::Bool || tb == Ty::Bool) {
                        return err(*at, "bool values can only be compared with `==` and `!=`");
                    }
                    Ok(Ty::Bool)
                }
                Bin::Add | Bin::Sub => match (ta, tb) {
                    (Ty::Date, Ty::Num) => Ok(Ty::Date),
                    (Ty::Date, Ty::Date) if *op == Bin::Sub => Ok(Ty::Num),
                    _ => {
                        expect(ta, &[Ty::Num], *at, "arithmetic")?;
                        expect(tb, &[Ty::Num], *at, "arithmetic")?;
                        Ok(Ty::Num)
                    }
                },
                Bin::Mul | Bin::Div | Bin::Rem => {
                    expect(ta, &[Ty::Num], *at, "arithmetic")?;
                    expect(tb, &[Ty::Num], *at, "arithmetic")?;
                    Ok(Ty::Num)
                }
            }
        }
        Node::Call(f, args, at) => {
            let t: Vec<Ty> = args.iter().map(|a| infer(a, m)).collect::<Result<_, _>>()?;
            let name = FUNCS
                .iter()
                .find(|x| x.1 == *f)
                .map(|x| x.0)
                .unwrap_or("function");
            let ctx = format!("`{name}`");
            match f {
                Func::Round => {
                    expect(t[0], &[Ty::Num], *at, &ctx)?;
                    if let Some(d) = t.get(1) {
                        expect(*d, &[Ty::Num], *at, &ctx)?;
                    }
                    Ok(Ty::Num)
                }
                Func::Floor | Func::Ceil | Func::Abs => {
                    expect(t[0], &[Ty::Num], *at, &ctx).map(|_| Ty::Num)
                }
                Func::Min | Func::Max => {
                    let mut u = Ty::Null;
                    for x in &t {
                        expect(*x, &[Ty::Num, Ty::Str, Ty::Date, Ty::Time], *at, &ctx)?;
                        u = unify(u, *x).ok_or_else(|| ExprError {
                            pos: *at,
                            msg: format!("{ctx} arguments must be the same kind of value"),
                        })?;
                    }
                    Ok(u)
                }
                Func::Coalesce => {
                    let mut u = Ty::Null;
                    for x in &t {
                        u = unify(u, *x).ok_or_else(|| ExprError {
                            pos: *at,
                            msg: format!("{ctx} arguments must be the same kind of value"),
                        })?;
                    }
                    Ok(u)
                }
                Func::If => {
                    expect(t[0], &[Ty::Bool], *at, "the condition of `if`")?;
                    unify(t[1], t[2]).ok_or_else(|| ExprError {
                        pos: *at,
                        msg: "both branches of `if` must be the same kind of value".into(),
                    })
                }
                Func::Concat => Ok(Ty::Str),
                Func::Len => expect(t[0], &[Ty::Str], *at, &ctx).map(|_| Ty::Num),
                Func::Upper | Func::Lower | Func::Trim => {
                    expect(t[0], &[Ty::Str], *at, &ctx).map(|_| Ty::Str)
                }
                Func::Today => Ok(Ty::Date),
                Func::Now => Ok(Ty::Time),
                Func::User => Ok(Ty::Str),
                Func::DaysBetween => {
                    expect(t[0], &[Ty::Date, Ty::Time], *at, &ctx)?;
                    expect(t[1], &[Ty::Date, Ty::Time], *at, &ctx)?;
                    Ok(Ty::Num)
                }
                Func::Year | Func::Month | Func::Day => {
                    expect(t[0], &[Ty::Date, Ty::Time], *at, &ctx).map(|_| Ty::Num)
                }
            }
        }
    }
}

fn expect(got: Ty, want: &[Ty], at: usize, what: &str) -> Result<(), ExprError> {
    if got == Ty::Null || want.contains(&got) {
        return Ok(());
    }
    let names: Vec<&str> = want.iter().map(|t| t.name()).collect();
    err(
        at,
        format!("{what} needs {}, got {}", names.join(" or "), got.name()),
    )
}

fn comparable(a: Ty, b: Ty) -> bool {
    a == Ty::Null
        || b == Ty::Null
        || a == b
        || matches!((a, b), (Ty::Date, Ty::Time) | (Ty::Time, Ty::Date))
}

fn unify(a: Ty, b: Ty) -> Option<Ty> {
    match (a, b) {
        (Ty::Null, x) | (x, Ty::Null) => Some(x),
        (x, y) if x == y => Some(x),
        (Ty::Date, Ty::Time) | (Ty::Time, Ty::Date) => Some(Ty::Time),
        _ => None,
    }
}

// ----------------------------------------------------------------------------- conversions

/// Parse `YYYY-MM-DD`.
pub fn parse_date(s: &str) -> Option<Date> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i32 = s.get(0..4)?.parse().ok()?;
    let mo: u8 = s.get(5..7)?.parse().ok()?;
    let d: u8 = s.get(8..10)?.parse().ok()?;
    Date::from_calendar_date(y, Month::try_from(mo).ok()?, d).ok()
}

/// Format as `YYYY-MM-DD`.
pub fn format_date(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day())
}

/// Format as RFC 3339 in UTC.
pub fn format_time(t: OffsetDateTime) -> String {
    t.to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .unwrap_or_default()
}

fn midnight(d: Date) -> OffsetDateTime {
    d.with_time(Time::MIDNIGHT).assume_utc()
}

fn as_time(v: &Val) -> Option<OffsetDateTime> {
    match v {
        Val::Time(t) => Some(*t),
        Val::Date(d) => Some(midnight(*d)),
        _ => None,
    }
}

fn json_num(n: &serde_json::Number) -> Option<Decimal> {
    if let Some(i) = n.as_i64() {
        return Some(Decimal::from(i));
    }
    let s = n.to_string();
    Decimal::from_str(&s)
        .ok()
        .or_else(|| Decimal::from_scientific(&s).ok())
}

/// Convert a stored JSON value of a field of type `ty` to an expression value.
pub fn from_json(v: &Value, ty: FieldType) -> Val {
    if v.is_null() {
        return Val::Null;
    }
    match ty {
        FieldType::Int | FieldType::Decimal | FieldType::Money => match v {
            Value::Number(n) => json_num(n).map(Val::Num).unwrap_or(Val::Null),
            Value::String(s) => Decimal::from_str(s.trim())
                .map(Val::Num)
                .unwrap_or(Val::Null),
            _ => Val::Null,
        },
        FieldType::Bool => v.as_bool().map(Val::Bool).unwrap_or(Val::Null),
        FieldType::Date => v
            .as_str()
            .and_then(parse_date)
            .map(Val::Date)
            .unwrap_or(Val::Null),
        FieldType::Datetime => v
            .as_str()
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
            .map(Val::Time)
            .unwrap_or(Val::Null),
        FieldType::Json | FieldType::File | FieldType::One2many | FieldType::Many2many => Val::Null,
        _ => v
            .as_str()
            .map(|s| Val::Str(s.to_string()))
            .unwrap_or(Val::Null),
    }
}

/// Convert an expression value to the JSON a field stores (money and decimal as exact strings).
pub fn to_json(v: &Val, f: &FieldDef) -> Value {
    match (v, f.ty) {
        (Val::Null, _) => Value::Null,
        (Val::Num(d), FieldType::Int) => d
            .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
            .to_i64()
            .map(Value::from)
            .unwrap_or(Value::Null),
        (Val::Num(d), FieldType::Decimal | FieldType::Money) => {
            let scale = f.effective_scale() as u32;
            let mut r = d.round_dp_with_strategy(scale, RoundingStrategy::MidpointAwayFromZero);
            r.rescale(scale);
            Value::String(r.to_string())
        }
        (Val::Bool(b), FieldType::Bool) => Value::Bool(*b),
        (Val::Date(d), FieldType::Date) => Value::String(format_date(*d)),
        (Val::Time(t), FieldType::Date) => {
            Value::String(format_date(t.to_offset(time::UtcOffset::UTC).date()))
        }
        (Val::Date(d), FieldType::Datetime) => Value::String(format_time(midnight(*d))),
        (Val::Time(t), FieldType::Datetime) => Value::String(format_time(*t)),
        (Val::Str(s), t) if t.is_textual() => Value::String(s.clone()),
        _ => Value::Null,
    }
}

fn show(v: &Val) -> String {
    match v {
        Val::Null => String::new(),
        Val::Bool(b) => b.to_string(),
        Val::Num(d) => d.normalize().to_string(),
        Val::Str(s) => s.clone(),
        Val::Date(d) => format_date(*d),
        Val::Time(t) => format_time(*t),
    }
}

// -------------------------------------------------------------------------------- evaluator

pub(crate) fn cmp_vals(a: &Val, b: &Val) -> Option<Ordering> {
    match (a, b) {
        (Val::Num(x), Val::Num(y)) => Some(x.cmp(y)),
        (Val::Str(x), Val::Str(y)) => Some(x.cmp(y)),
        (Val::Bool(x), Val::Bool(y)) => Some(x.cmp(y)),
        (Val::Date(x), Val::Date(y)) => Some(x.cmp(y)),
        (Val::Time(_) | Val::Date(_), Val::Time(_) | Val::Date(_)) => {
            Some(as_time(a)?.cmp(&as_time(b)?))
        }
        _ => None,
    }
}

fn truthy(v: &Val) -> bool {
    matches!(v, Val::Bool(true))
}

fn eval(n: &Node, cx: &EvalCtx) -> Result<Val, Missing> {
    Ok(match n {
        Node::Lit(v) => v.clone(),
        Node::Field(name, _) => match cx.rec.get(name) {
            None => return Err(Missing(name.clone())),
            Some(v) => {
                let ty = system_column_type(name)
                    .or_else(|| cx.model.fields.get(name).map(|f| f.ty))
                    .unwrap_or(FieldType::String);
                from_json(v, ty)
            }
        },
        Node::Neg(a, _) => match eval(a, cx)? {
            Val::Num(d) => Val::Num(-d),
            _ => Val::Null,
        },
        Node::Not(a) => Val::Bool(!truthy(&eval(a, cx)?)),
        Node::Bin(op, a, b, _) => match op {
            Bin::Or => {
                let l = eval(a, cx)?;
                if truthy(&l) {
                    Val::Bool(true)
                } else {
                    Val::Bool(truthy(&eval(b, cx)?))
                }
            }
            Bin::And => {
                let l = eval(a, cx)?;
                if !truthy(&l) {
                    Val::Bool(false)
                } else {
                    Val::Bool(truthy(&eval(b, cx)?))
                }
            }
            _ => binary(*op, eval(a, cx)?, eval(b, cx)?),
        },
        Node::Call(f, args, _) => call(*f, args, cx)?,
    })
}

fn binary(op: Bin, l: Val, r: Val) -> Val {
    match op {
        Bin::Eq => Val::Bool(l == r || cmp_vals(&l, &r) == Some(Ordering::Equal)),
        Bin::Ne => Val::Bool(!(l == r || cmp_vals(&l, &r) == Some(Ordering::Equal))),
        Bin::Lt | Bin::Lte | Bin::Gt | Bin::Gte => {
            if l == Val::Null || r == Val::Null {
                return Val::Null;
            }
            match cmp_vals(&l, &r) {
                None => Val::Null,
                Some(o) => Val::Bool(match op {
                    Bin::Lt => o == Ordering::Less,
                    Bin::Lte => o != Ordering::Greater,
                    Bin::Gt => o == Ordering::Greater,
                    _ => o != Ordering::Less,
                }),
            }
        }
        Bin::Add | Bin::Sub => match (&l, &r) {
            (Val::Num(x), Val::Num(y)) => {
                let v = if op == Bin::Add {
                    x.checked_add(*y)
                } else {
                    x.checked_sub(*y)
                };
                v.map(Val::Num).unwrap_or(Val::Null)
            }
            (Val::Date(d), Val::Num(n)) => {
                let days = n.trunc().to_i64().unwrap_or(0);
                let days = if op == Bin::Add { days } else { -days };
                d.checked_add(time::Duration::days(days))
                    .map(Val::Date)
                    .unwrap_or(Val::Null)
            }
            (Val::Date(x), Val::Date(y)) if op == Bin::Sub => {
                Val::Num(Decimal::from((*x - *y).whole_days()))
            }
            _ => Val::Null,
        },
        Bin::Mul | Bin::Div | Bin::Rem => match (&l, &r) {
            (Val::Num(x), Val::Num(y)) => {
                let v = match op {
                    Bin::Mul => x.checked_mul(*y),
                    Bin::Div if y.is_zero() => None,
                    Bin::Div => x.checked_div(*y),
                    _ if y.is_zero() => None,
                    _ => x.checked_rem(*y),
                };
                v.map(Val::Num).unwrap_or(Val::Null)
            }
            _ => Val::Null,
        },
        Bin::Or | Bin::And => Val::Null,
    }
}

fn call(f: Func, args: &[Node], cx: &EvalCtx) -> Result<Val, Missing> {
    // `if` and `coalesce` evaluate lazily, so a field in an unused branch need not be present.
    match f {
        Func::If => {
            let c = eval(&args[0], cx)?;
            return eval(if truthy(&c) { &args[1] } else { &args[2] }, cx);
        }
        Func::Coalesce => {
            for a in args {
                let v = eval(a, cx)?;
                if v != Val::Null {
                    return Ok(v);
                }
            }
            return Ok(Val::Null);
        }
        _ => {}
    }
    let v: Vec<Val> = args.iter().map(|a| eval(a, cx)).collect::<Result<_, _>>()?;
    Ok(match f {
        Func::Round => match &v[0] {
            Val::Num(d) => {
                let dp = match v.get(1) {
                    Some(Val::Num(n)) => n.to_i64().unwrap_or(0).clamp(0, 28) as u32,
                    Some(_) => return Ok(Val::Null),
                    None => 0,
                };
                Val::Num(d.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero))
            }
            _ => Val::Null,
        },
        Func::Floor => num1(&v[0], |d| d.floor()),
        Func::Ceil => num1(&v[0], |d| d.ceil()),
        Func::Abs => num1(&v[0], |d| d.abs()),
        Func::Min | Func::Max => {
            let mut best: Option<&Val> = None;
            for x in &v {
                if *x == Val::Null {
                    return Ok(Val::Null);
                }
                best = match best {
                    None => Some(x),
                    Some(b) => match cmp_vals(x, b) {
                        Some(o)
                            if (f == Func::Min && o == Ordering::Less)
                                || (f == Func::Max && o == Ordering::Greater) =>
                        {
                            Some(x)
                        }
                        Some(_) => Some(b),
                        None => return Ok(Val::Null),
                    },
                };
            }
            best.cloned().unwrap_or(Val::Null)
        }
        Func::Concat => Val::Str(v.iter().map(show).collect()),
        Func::Len => match &v[0] {
            Val::Str(s) => Val::Num(Decimal::from(s.chars().count() as i64)),
            _ => Val::Null,
        },
        Func::Upper => str1(&v[0], |s| s.to_uppercase()),
        Func::Lower => str1(&v[0], |s| s.to_lowercase()),
        Func::Trim => str1(&v[0], |s| s.trim().to_string()),
        Func::Today => Val::Date(cx.now.to_offset(time::UtcOffset::UTC).date()),
        Func::Now => Val::Time(cx.now),
        Func::User => cx
            .user
            .map(|u| Val::Str(u.to_string()))
            .unwrap_or(Val::Null),
        Func::DaysBetween => match (as_time(&v[0]), as_time(&v[1])) {
            (Some(a), Some(b)) => Val::Num(Decimal::from((b - a).whole_days())),
            _ => Val::Null,
        },
        Func::Year => date_part(&v[0], |d| d.year() as i64),
        Func::Month => date_part(&v[0], |d| d.month() as i64),
        Func::Day => date_part(&v[0], |d| d.day() as i64),
        Func::If | Func::Coalesce => Val::Null,
    })
}

fn num1(v: &Val, f: impl Fn(Decimal) -> Decimal) -> Val {
    match v {
        Val::Num(d) => Val::Num(f(*d)),
        _ => Val::Null,
    }
}

fn str1(v: &Val, f: impl Fn(&str) -> String) -> Val {
    match v {
        Val::Str(s) => Val::Str(f(s)),
        _ => Val::Null,
    }
}

fn date_part(v: &Val, f: impl Fn(Date) -> i64) -> Val {
    match as_time(v) {
        Some(t) => Val::Num(Decimal::from(f(t.to_offset(time::UtcOffset::UTC).date()))),
        None => Val::Null,
    }
}

#[cfg(test)]
mod tests {
    // Tests arrive in M7 (owner's instruction).
}
