//! Portable SQL access layer.
//!
//! Everything under `src/db/` used to talk to `rusqlite` directly, which made
//! SQLite an implementation detail of every query. This module keeps the same
//! call shape (`conn.execute(sql, params)`, `conn.prepare(..).query_map(..)`,
//! `row.get("column")`) but dispatches to the configured backend:
//!
//! * [`Dialect`] compiles the SQLite-flavoured SQL the data layer writes into
//!   the dialect of the live connection,
//! * [`Connection`] wraps one live connection (`rusqlite`, `postgres` or
//!   `mysql`) behind interior mutability so the existing `&Connection`
//!   signatures keep working,
//! * [`Row`] materialises a result row once so the same row reader runs on all
//!   three backends.
//!
//! Queries execute synchronously. The caller (`Db::with`/`Db::call`) owns the
//! connection mutex and moves the work onto the blocking pool, exactly as it
//! did for SQLite.

pub mod backend;
pub mod dialect;

pub use backend::Backend;
pub use dialect::Dialect;

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use crate::error::{Error, Result};

/// One bound or fetched SQL value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(v) => Some(*v),
            Self::Real(v) if v.fract() == 0.0 => Some(*v as i64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(v) => Some(v.as_str()),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "NULL",
            Self::Integer(_) => "integer",
            Self::Real(_) => "real",
            Self::Text(_) => "text",
            Self::Blob(_) => "blob",
        }
    }
}

/// `rusqlite::types::Value` path compatibility: query builders in the data
/// layer pass `Value::Integer(..)` and friends around.
pub mod types {
    pub use super::Value;
}

/// `rusqlite::params!` equivalent: binds every expression as a value.
#[macro_export]
macro_rules! params {
    () => {
        ::std::vec::Vec::<$crate::db::sql::Value>::new()
    };
    ($($value:expr),+ $(,)?) => {
        vec![$( $crate::db::sql::ToSql::to_sql(&$value) ),+]
    };
}

/// A value that can be bound to a placeholder.
pub trait ToSql {
    fn to_sql(&self) -> Value;
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self) -> Value {
        (*self).to_sql()
    }
}

macro_rules! to_sql_integer {
    ($($ty:ty),* $(,)?) => {
        $(
            impl ToSql for $ty {
                fn to_sql(&self) -> Value {
                    Value::Integer(*self as i64)
                }
            }
        )*
    };
}

to_sql_integer!(i8, i16, i32, i64, u8, u16, u32, u64, usize, isize);

impl ToSql for f64 {
    fn to_sql(&self) -> Value {
        Value::Real(*self)
    }
}

impl ToSql for f32 {
    fn to_sql(&self) -> Value {
        Value::Real(f64::from(*self))
    }
}

impl ToSql for bool {
    fn to_sql(&self) -> Value {
        Value::Integer(i64::from(*self))
    }
}

impl ToSql for str {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string())
    }
}

impl ToSql for String {
    fn to_sql(&self) -> Value {
        Value::Text(self.clone())
    }
}

impl ToSql for std::path::Path {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string_lossy().into_owned())
    }
}

impl ToSql for std::path::PathBuf {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string_lossy().into_owned())
    }
}

impl ToSql for [u8] {
    fn to_sql(&self) -> Value {
        Value::Blob(self.to_vec())
    }
}

impl ToSql for Vec<u8> {
    fn to_sql(&self) -> Value {
        Value::Blob(self.clone())
    }
}

impl ToSql for Value {
    fn to_sql(&self) -> Value {
        self.clone()
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self) -> Value {
        match self {
            Some(value) => value.to_sql(),
            None => Value::Null,
        }
    }
}

impl ToSql for chrono::DateTime<chrono::Utc> {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_rfc3339())
    }
}

/// A set of positional parameters.
pub trait Params {
    fn into_values(self) -> Vec<Value>;
}

impl Params for () {
    fn into_values(self) -> Vec<Value> {
        Vec::new()
    }
}

/// The empty array literal `[]` in existing call sites.
impl Params for [&dyn ToSql; 0] {
    fn into_values(self) -> Vec<Value> {
        Vec::new()
    }
}

impl Params for Vec<Value> {
    fn into_values(self) -> Vec<Value> {
        self
    }
}

impl<T: ToSql> Params for &Vec<T> {
    fn into_values(self) -> Vec<Value> {
        self.iter().map(ToSql::to_sql).collect()
    }
}

impl<T: ToSql> Params for &[T] {
    fn into_values(self) -> Vec<Value> {
        self.iter().map(ToSql::to_sql).collect()
    }
}

macro_rules! fixed_array_params {
    ($($n:literal),* $(,)?) => {
        $(
            impl<T: ToSql> Params for [T; $n] {
                fn into_values(self) -> Vec<Value> {
                    self.iter().map(ToSql::to_sql).collect()
                }
            }
        )*
    };
}

fixed_array_params!(
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32
);

macro_rules! tuple_params {
    ($(($($t:ident),+)),* $(,)?) => {
        $(
            #[allow(non_snake_case)]
            impl<$($t: ToSql),+> Params for ($($t,)+) {
                fn into_values(self) -> Vec<Value> {
                    let ($($t,)+) = self;
                    vec![$($t.to_sql()),+]
                }
            }
        )*
    };
}

tuple_params!((A), (A, B), (A, B, C), (A, B, C, D), (A, B, C, D, E));

/// Adapter so any iterator over values can be used as parameters.
pub struct ParamsFromIter<I>(I);

pub fn params_from_iter<I>(iter: I) -> ParamsFromIter<I>
where
    I: IntoIterator,
    I::Item: ToSql,
{
    ParamsFromIter(iter)
}

impl<I> Params for ParamsFromIter<I>
where
    I: IntoIterator,
    I::Item: ToSql,
{
    fn into_values(self) -> Vec<Value> {
        self.0
            .into_iter()
            .map(|value| value.to_sql())
            .collect::<Vec<_>>()
    }
}

pub use crate::params;

// --- placeholder lists --------------------------------------------------
//
// Some queries filter by a whole list (`post_id IN (…)`). SQLite callers used
// to pass a JSON array to `json_each`; the backends share these helpers
// instead, so every list becomes real placeholders and stays indexable.

/// `?start, ?start+1, …` (the dialect layer renumbers them per backend).
pub fn placeholders(start: usize, count: usize) -> String {
    (0..count)
        .map(|offset| format!("?{}", start + offset))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `(?1, ?2, …)`, or `(NULL)` for an empty list (matches nothing).
pub fn in_list(start: usize, count: usize) -> String {
    if count == 0 {
        "(NULL)".to_string()
    } else {
        format!("({})", placeholders(start, count))
    }
}

/// `((?1, ?2), (?3, ?4), …)` for row-value comparisons, `(NULL)` when empty.
pub fn tuple_in_list(start: usize, count: usize, width: usize) -> String {
    if count == 0 || width == 0 {
        return "(NULL)".to_string();
    }
    let mut out = String::from("(");
    for row in 0..count {
        if row > 0 {
            out.push_str(", ");
        }
        out.push('(');
        out.push_str(&placeholders(start + row * width, width));
        out.push(')');
    }
    out.push(')');
    out
}

/// `AND <col> NOT IN (…)`, or nothing when the list is empty (no exclusions).
pub fn and_not_in(col: &str, start: usize, count: usize) -> String {
    if count == 0 {
        String::new()
    } else {
        format!(" AND {col} NOT IN ({})", placeholders(start, count))
    }
}

/// A CTE source of one column: `SELECT ?1 AS col UNION ALL …`.
pub fn cte_values(column: &str, start: usize, count: usize) -> String {
    if count == 0 {
        // A portable empty one-row source: MySQL needs a FROM for WHERE.
        return format!("SELECT NULL AS {column} FROM (SELECT 1) AS one WHERE 1 = 0");
    }
    (0..count)
        .map(|offset| format!("SELECT ?{} AS {column}", start + offset))
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

/// Column selector for [`Row::get`].
pub trait RowIndex {
    fn index(&self, columns: &[String]) -> Result<usize>;
}

impl RowIndex for usize {
    fn index(&self, columns: &[String]) -> Result<usize> {
        if *self >= columns.len() {
            return Err(Error::DbType(format!(
                "column index {self} out of range ({} columns)",
                columns.len()
            )));
        }
        Ok(*self)
    }
}

impl RowIndex for str {
    fn index(&self, columns: &[String]) -> Result<usize> {
        columns
            .iter()
            .position(|name| name == self)
            .ok_or_else(|| Error::DbType(format!("no column named {self}")))
    }
}

impl RowIndex for &str {
    fn index(&self, columns: &[String]) -> Result<usize> {
        (*self).index(columns)
    }
}

impl RowIndex for String {
    fn index(&self, columns: &[String]) -> Result<usize> {
        self.as_str().index(columns)
    }
}

/// A value readable from a result column.
pub trait FromValue: Sized {
    fn from_value(value: &Value) -> Result<Self>;
}

impl FromValue for Value {
    fn from_value(value: &Value) -> Result<Self> {
        Ok(value.clone())
    }
}

impl FromValue for i64 {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Integer(v) => Ok(*v),
            Value::Real(v) if v.fract() == 0.0 => Ok(*v as i64),
            other => Err(Error::DbType(format!(
                "expected an integer, found {}",
                other.type_name()
            ))),
        }
    }
}

impl FromValue for i32 {
    fn from_value(value: &Value) -> Result<Self> {
        i64::from_value(value).map(|v| v as i32)
    }
}

impl FromValue for i16 {
    fn from_value(value: &Value) -> Result<Self> {
        i64::from_value(value).map(|v| v as i16)
    }
}

impl FromValue for u16 {
    fn from_value(value: &Value) -> Result<Self> {
        i64::from_value(value).map(|v| v as u16)
    }
}

impl FromValue for u8 {
    fn from_value(value: &Value) -> Result<Self> {
        i64::from_value(value).map(|v| v as u8)
    }
}

impl FromValue for u64 {
    fn from_value(value: &Value) -> Result<Self> {
        i64::from_value(value).map(|v| v as u64)
    }
}

impl FromValue for u32 {
    fn from_value(value: &Value) -> Result<Self> {
        i64::from_value(value).map(|v| v as u32)
    }
}

impl FromValue for f64 {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Real(v) => Ok(*v),
            Value::Integer(v) => Ok(*v as f64),
            other => Err(Error::DbType(format!(
                "expected a real number, found {}",
                other.type_name()
            ))),
        }
    }
}

impl FromValue for bool {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Integer(v) => Ok(*v != 0),
            Value::Text(v) => Ok(matches!(v.as_str(), "t" | "true" | "1")),
            other => Err(Error::DbType(format!(
                "expected a boolean, found {}",
                other.type_name()
            ))),
        }
    }
}

impl FromValue for String {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Text(v) => Ok(v.clone()),
            Value::Blob(v) => String::from_utf8(v.clone())
                .map_err(|_| Error::DbType("blob is not valid UTF-8".into())),
            Value::Integer(v) => Ok(v.to_string()),
            Value::Real(v) => Ok(v.to_string()),
            Value::Null => Err(Error::DbType("expected text, found NULL".into())),
        }
    }
}

impl FromValue for Vec<u8> {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Blob(v) => Ok(v.clone()),
            Value::Text(v) => Ok(v.as_bytes().to_vec()),
            other => Err(Error::DbType(format!(
                "expected a blob, found {}",
                other.type_name()
            ))),
        }
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Null => Ok(None),
            other => T::from_value(other).map(Some),
        }
    }
}

/// A result row, materialised so every backend reuses the same readers.
#[derive(Clone, Debug)]
pub struct Row {
    columns: Arc<Vec<String>>,
    values: Vec<Value>,
}

impl Row {
    pub(crate) fn new(columns: Arc<Vec<String>>, values: Vec<Value>) -> Self {
        Self { columns, values }
    }

    pub fn get<I: RowIndex, T: FromValue>(&self, index: I) -> Result<T> {
        let value = self.value(index)?;
        T::from_value(value)
    }

    pub fn value<I: RowIndex>(&self, index: I) -> Result<&Value> {
        let idx = index.index(&self.columns)?;
        self.values
            .get(idx)
            .ok_or_else(|| Error::DbType(format!("column {idx} missing from row")))
    }

    pub fn column_names(&self) -> &[String] {
        &self.columns
    }
}

/// `Result<T>` → `Result<Option<T>>` for queries that may match nothing.
pub trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(Error::NoRows) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransactionBehavior {
    #[default]
    Deferred,
    Immediate,
    Exclusive,
}

/// A live connection to the configured database.
pub struct Connection<'a> {
    backend: RefCell<&'a mut Backend>,
}

impl<'a> Connection<'a> {
    pub(crate) fn new(backend: &'a mut Backend) -> Self {
        Self {
            backend: RefCell::new(backend),
        }
    }

    pub fn dialect(&self) -> Dialect {
        self.backend.borrow().dialect()
    }

    pub(crate) fn with_backend<T>(&self, f: impl FnOnce(&mut Backend) -> Result<T>) -> Result<T> {
        let mut guard = self.backend.borrow_mut();
        f(&mut guard)
    }

    /// Execute one statement, returning the number of affected rows.
    pub fn execute(&self, sql: &str, params: impl Params) -> Result<usize> {
        let values = params.into_values();
        let plan = dialect::plan(self.dialect(), sql, values.len())?;
        self.with_backend(|backend| backend.execute(&plan, &values))
    }

    /// Execute a DDL batch. Statements run in order; the batch is not atomic.
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        self.with_backend(|backend| backend.execute_batch(sql))
    }

    /// Run a query expected to return exactly one row.
    pub fn query_row<T>(
        &self,
        sql: &str,
        params: impl Params,
        f: impl FnOnce(&Row) -> Result<T>,
    ) -> Result<T> {
        let values = params.into_values();
        let plan = dialect::plan(self.dialect(), sql, values.len())?;
        let rows = self.with_backend(|backend| backend.query(&plan, &values))?;
        match rows.into_iter().next() {
            Some(row) => f(&row),
            None => Err(Error::NoRows),
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_, 'a>> {
        Ok(Statement {
            conn: self,
            sql: sql.to_string(),
        })
    }

    pub fn prepare_cached(&self, sql: &str) -> Result<Statement<'_, 'a>> {
        self.prepare(sql)
    }

    /// Run an INSERT ending in `RETURNING id` and return the new id.
    ///
    /// MySQL has no `RETURNING`; it runs the plain insert and reads
    /// `LAST_INSERT_ID()`, which is exactly the id of the row just inserted.
    pub fn insert_returning_id(&self, sql: &str, params: impl Params) -> Result<i64> {
        if self.dialect() != Dialect::MySql {
            return self.query_row(sql, params, |row| row.get(0));
        }
        self.execute(&dialect::strip_returning(sql), params)?;
        self.last_insert_rowid()
    }

    /// Row id of the most recent insert on this connection.
    pub fn last_insert_rowid(&self) -> Result<i64> {
        self.with_backend(Backend::last_insert_rowid)
    }

    pub fn transaction(&self) -> Result<Transaction<'_, 'a>> {
        self.transaction_with_behavior(TransactionBehavior::Deferred)
    }

    pub fn transaction_with_behavior(
        &self,
        behavior: TransactionBehavior,
    ) -> Result<Transaction<'_, 'a>> {
        let sql = match (self.dialect(), behavior) {
            (Dialect::Sqlite, TransactionBehavior::Immediate) => "BEGIN IMMEDIATE",
            (Dialect::Sqlite, TransactionBehavior::Exclusive) => "BEGIN EXCLUSIVE",
            _ => "BEGIN",
        };
        // MySQL starts transactions implicitly with the first statement, so a
        // BEGIN is harmless but not required.
        self.with_backend(|backend| backend.execute_batch(sql))?;
        Ok(Transaction {
            conn: self,
            finished: Cell::new(false),
        })
    }

    /// SQLite-only `PRAGMA` write. Kept for tests and the SQLite schema
    /// migrations; server backends return an error.
    pub fn pragma_update(&self, schema: Option<&str>, name: &str, value: impl ToSql) -> Result<()> {
        let value = match value.to_sql() {
            Value::Integer(v) => v.to_string(),
            Value::Text(v) => v,
            Value::Null => "NULL".to_string(),
            other => {
                return Err(Error::invalid(format!(
                    "pragma value must be a scalar, got {}",
                    other.type_name()
                )));
            }
        };
        let schema = schema.map(|s| format!("{s}.")).unwrap_or_default();
        let sql = format!("PRAGMA {schema}{name} = {value}");
        self.with_backend(|backend| backend.execute_batch(&sql))
    }
}

/// A prepared statement. Rows are collected when the query runs.
pub struct Statement<'c, 'a> {
    conn: &'c Connection<'a>,
    sql: String,
}

impl Statement<'_, '_> {
    pub fn query_map<P, F, T>(&mut self, params: P, f: F) -> Result<MappedRows<F, T>>
    where
        P: Params,
        F: FnMut(&Row) -> Result<T>,
    {
        let rows = self.rows(params)?;
        Ok(MappedRows {
            rows,
            f,
            _marker: std::marker::PhantomData,
        })
    }

    fn rows(&self, params: impl Params) -> Result<std::vec::IntoIter<Row>> {
        let values = params.into_values();
        let plan = dialect::plan(self.conn.dialect(), &self.sql, values.len())?;
        let rows = self
            .conn
            .with_backend(|backend| backend.query(&plan, &values))?;
        Ok(rows.into_iter())
    }

    pub fn query<P: Params>(&mut self, params: P) -> Result<Rows> {
        Ok(Rows {
            rows: self.rows(params)?,
        })
    }

    pub fn query_row<P: Params, T>(
        &mut self,
        params: P,
        f: impl FnOnce(&Row) -> Result<T>,
    ) -> Result<T> {
        match self.rows(params)?.next() {
            Some(row) => f(&row),
            None => Err(Error::NoRows),
        }
    }

    pub fn execute<P: Params>(&mut self, params: P) -> Result<usize> {
        self.conn.execute(&self.sql, params)
    }
}

pub struct MappedRows<F, T> {
    rows: std::vec::IntoIter<Row>,
    f: F,
    _marker: std::marker::PhantomData<fn() -> T>,
}

impl<F, T> Iterator for MappedRows<F, T>
where
    F: FnMut(&Row) -> Result<T>,
{
    type Item = Result<T>;

    fn next(&mut self) -> Option<Self::Item> {
        let f = &mut self.f;
        self.rows.next().map(|row| f(&row))
    }
}

pub struct Rows {
    rows: std::vec::IntoIter<Row>,
}

impl Rows {
    /// `rusqlite::Rows::next` equivalent: `Ok(None)` at the end.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<Row>> {
        Ok(self.rows.next())
    }
}

/// An open transaction. Dropping it without [`Transaction::commit`] rolls back.
pub struct Transaction<'c, 'a> {
    conn: &'c Connection<'a>,
    finished: Cell<bool>,
}

impl<'c, 'a> Transaction<'c, 'a> {
    pub fn commit(self) -> Result<()> {
        self.conn
            .with_backend(|backend| backend.execute_batch("COMMIT"))?;
        self.finished.set(true);
        Ok(())
    }

    pub fn rollback(self) -> Result<()> {
        let result = self
            .conn
            .with_backend(|backend| backend.execute_batch("ROLLBACK"));
        self.finished.set(true);
        result
    }
}

impl<'c, 'a> std::ops::Deref for Transaction<'c, 'a> {
    type Target = Connection<'a>;

    fn deref(&self) -> &Self::Target {
        self.conn
    }
}

impl Drop for Transaction<'_, '_> {
    fn drop(&mut self) {
        if !self.finished.get() {
            let _ = self
                .conn
                .with_backend(|backend| backend.execute_batch("ROLLBACK"));
        }
    }
}
