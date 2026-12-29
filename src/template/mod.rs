//! Structure templates: TOML files that describe a binary format.

mod expr;
mod fields;
mod library;
mod parse;
mod run;

pub use fields::{Field, Fields};
pub use library::Library;
pub use run::{Run, start};

use crate::inspect::Endian;

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    /// Any one of these is enough to choose the template.
    pub matches: Vec<Match>,
    pub endian: Endian,
    pub body: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub offset: u64,
    /// Value and mask of each byte.
    pub bytes: Vec<(u8, u8)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub line: u32,
    pub cond: Option<Expr>,
    pub at: Option<Expr>,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Field {
        name: String,
        ty: Type,
        hex: bool,
        values: Vec<(i128, String)>,
    },
    Group(Group),
    /// Entries that belong to the enclosing group.
    Bundle(Vec<Entry>),
    Skip(Expr),
    Endian(Endian),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub repeat: Repeat,
    pub size: Option<Expr>,
    pub endian: Option<Endian>,
    pub show: Option<Expr>,
    pub body: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Repeat {
    Once,
    Times(Expr),
    ToEnd { until: Option<Expr> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Number(Number),
    Numbers(Number, Expr),
    Bytes(Expr),
    Ascii(Expr),
    Utf8(Expr),
    Cstr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    U8,
    U16,
    U24,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Int(i128),
    Text(Vec<u8>),
    Path(Vec<Step>),
    Here,
    Start,
    Index,
    FileSize,
    Find {
        text: Box<Expr>,
        limit: Box<Expr>,
        backward: bool,
    },
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Name(String),
    Index(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitAnd,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// A mistake in a template, with its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mistake {
    pub line: u32,
    pub text: String,
}
