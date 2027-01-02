use crate::core::catalog::{ColumnDef, ColumnType, KeyEncoding, TableSchema};
use crate::core::db::Database;
use crate::core::error::{Err, ErrCode};
use crate::core::types::WriteOp;
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlValue {
    pub fn display(&self) -> String {
        match self {
            SqlValue::Null => "NULL".into(),
            SqlValue::Int(v) => v.to_string(),
            SqlValue::Float(v) => v.to_string(),
            SqlValue::Text(v) => v.clone(),
            SqlValue::Blob(b) => {
                let mut s = String::from("X'");
                for x in b {
                    s.push_str(&format!("{x:02X}"));
                }
                s.push('\'');
                s
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<SqlValue>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExecResult {
    Rows(QueryResult),
    Affected { rows: u64 },
}

#[derive(Debug, Clone, PartialEq)]
enum Literal {
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
    Null,
}

#[derive(Debug, Clone, PartialEq)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
    IsNull,
    IsNotNull,
}

type Filter = Vec<Vec<Pred>>;

#[derive(Debug, Clone)]
struct Pred {
    column: String,
    op: CmpOp,
    value: Literal,
}

#[derive(Debug, Clone)]
enum SelectItem {
    Star,
    Column(String),
    Aggregate(AggFn, Option<String>),
    History(String),
}

#[derive(Debug, Clone)]
enum AggFn {
    Count,
    Sum,
    Min,
    Max,
}

#[derive(Debug, Clone)]
struct HavingCond {
    agg: AggFn,
    arg: Option<String>,
    op: CmpOp,
    value: Literal,
}

#[derive(Debug, Clone)]
struct OrderSpec {
    column: String,
    desc: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
}

#[derive(Debug, Clone)]
struct JoinSpec {
    kind: JoinKind,
    table: String,
    left: String,
    right: String,
}

#[derive(Debug, Clone)]
struct SelectStmt {
    items: Vec<SelectItem>,
    table: String,
    join: Option<JoinSpec>,
    as_of: Option<u64>,
    known_seq: Option<u64>,
    snapshot: Option<String>,
    filter: Filter,
    group_by: Vec<String>,
    having: Vec<HavingCond>,
    order: Vec<OrderSpec>,
    limit: Option<u64>,
    offset: Option<u64>,
}

#[derive(Debug, Clone)]
enum Statement {
    CreateTable {
        schema: TableSchema,
        if_not_exists: bool,
    },
    DropTable {
        name: String,
        if_exists: bool,
    },
    CreateSnapshot(String),
    DropSnapshot(String),
    CreateIndex {
        name: String,
        table: String,
        column: String,
        if_not_exists: bool,
    },
    DropIndex {
        name: String,
        table: String,
        if_exists: bool,
    },
    Insert {
        table: String,
        columns: Vec<String>,
        rows: Vec<Vec<Literal>>,
    },
    Select(SelectStmt),
    Update {
        table: String,
        set: Vec<(String, Literal)>,
        filter: Filter,
    },
    Delete {
        table: String,
        filter: Filter,
    },
    AlterAddColumn {
        table: String,
        column: ColumnDef,
    },
    AlterDropColumn {
        table: String,
        column: String,
    },
    Begin,
    Commit,
    Rollback,
    Savepoint(String),
    RollbackToSavepoint(String),
    ReleaseSavepoint(String),
}

pub(super) fn syntax(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::SqlSyntax, msg)
}
pub(super) fn semantic(msg: impl Into<String>) -> Err {
    Err::new(ErrCode::SqlSemantic, msg)
}

mod exec;
mod parser;
pub use exec::{bind_params, execute, execute_params, split_statements};

#[cfg(test)]
mod tests;
