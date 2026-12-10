//! Backend implementations behind [`super::Connection`].
//!
//! SQLite is embedded and synchronous. PostgreSQL and MySQL are network
//! servers, so their clients are synchronous as well (the `postgres` crate is a
//! blocking wrapper around `tokio-postgres`, and `mysql` is a blocking client).
//! The PostgreSQL client drives its own single-threaded tokio runtime, which
//! must not be created or blocked from inside an async task, so it lives on a
//! dedicated OS thread and receives query jobs over a channel. That also keeps
//! the data layer's "one connection behind a mutex" model intact.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;

use mysql::prelude::Queryable;

use crate::error::{Error, Result};

use super::dialect::{self, Dialect, Plan};
use super::{Row, Value};

pub enum Backend {
    Sqlite(rusqlite::Connection),
    Postgres(PgConnection),
    MySql(mysql::Conn),
}

impl Backend {
    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Sqlite(_) => Dialect::Sqlite,
            Self::Postgres(_) => Dialect::Postgres,
            Self::MySql(_) => Dialect::MySql,
        }
    }

    pub fn sqlite(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = rusqlite::Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;",
        )?;
        Ok(Self::Sqlite(conn))
    }

    pub fn sqlite_in_memory() -> Result<Self> {
        let conn = rusqlite::Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        Ok(Self::Sqlite(conn))
    }

    pub fn postgres(url: &str) -> Result<Self> {
        Ok(Self::Postgres(PgConnection::open(url)?))
    }

    pub fn mysql(url: &str) -> Result<Self> {
        let mut conn = mysql::Conn::new(mysql_opts(url)?)?;
        // Match the schema's collation for bound strings and CAST(... AS CHAR).
        conn.query_drop("SET NAMES utf8mb4 COLLATE utf8mb4_0900_ai_ci")?;
        Ok(Self::MySql(conn))
    }

    /// A borrowed facade connection over this backend.
    pub fn conn(&mut self) -> super::Connection<'_> {
        super::Connection::new(self)
    }

    /// The raw SQLite handle, for the two SQLite-only features (schema
    /// migrations and `merge`, which attaches another database file).
    pub fn as_sqlite(&mut self) -> Option<&mut rusqlite::Connection> {
        match self {
            Self::Sqlite(conn) => Some(conn),
            _ => None,
        }
    }

    pub fn execute(&mut self, plan: &Plan, values: &[Value]) -> Result<usize> {
        match self {
            Self::Sqlite(conn) => {
                let params: Vec<rusqlite::types::Value> =
                    plan.bind_values(values).iter().map(sqlite_value).collect();
                let affected = conn.execute(&plan.sql, rusqlite::params_from_iter(params))?;
                Ok(affected)
            }
            Self::Postgres(conn) => {
                let sql = plan.sql.clone();
                let bound = plan.bind_values(values);
                let affected = conn.run(move |client| {
                    let refs = pg_refs(&bound);
                    client
                        .execute(sql.as_str(), &refs)
                        .map(|count| count as usize)
                        .map_err(pg_error)
                })?;
                Ok(affected)
            }
            Self::MySql(conn) => {
                let params = mysql_params(&plan.bind_values(values));
                let result = conn.exec_iter(plan.sql.as_str(), params)?;
                let affected = result.affected_rows() as usize;
                Ok(affected)
            }
        }
    }

    pub fn query(&mut self, plan: &Plan, values: &[Value]) -> Result<Vec<Row>> {
        match self {
            Self::Sqlite(conn) => {
                let params: Vec<rusqlite::types::Value> =
                    plan.bind_values(values).iter().map(sqlite_value).collect();
                let mut stmt = conn.prepare(&plan.sql)?;
                let columns: Arc<Vec<String>> =
                    Arc::new(stmt.column_names().map(str::to_string).collect());
                let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
                let mut out = Vec::new();
                while let Some(row) = rows.next()? {
                    let mut cells = Vec::with_capacity(columns.len());
                    for idx in 0..columns.len() {
                        cells.push(sqlite_cell(row.get_ref(idx)?)?);
                    }
                    out.push(Row::new(Arc::clone(&columns), cells));
                }
                Ok(out)
            }
            Self::Postgres(conn) => {
                let sql = plan.sql.clone();
                let bound = plan.bind_values(values);
                conn.run(move |client| {
                    let refs = pg_refs(&bound);
                    let rows = client.query(sql.as_str(), &refs).map_err(pg_error)?;
                    rows.iter().map(pg_row).collect()
                })
            }
            Self::MySql(conn) => {
                let params = mysql_params(&plan.bind_values(values));
                let result = conn.exec_iter(plan.sql.as_str(), params)?;
                let rows: Vec<mysql::Row> = result.collect::<mysql::Result<Vec<_>>>()?;
                rows.iter().map(mysql_row).collect()
            }
        }
    }

    pub fn execute_batch(&mut self, sql: &str) -> Result<()> {
        match self {
            Self::Sqlite(conn) => {
                conn.execute_batch(sql)?;
                Ok(())
            }
            Self::Postgres(conn) => {
                let sql = sql.to_string();
                conn.run(move |client| client.batch_execute(&sql).map_err(pg_error))
            }
            Self::MySql(conn) => {
                for statement in dialect::split_statements(sql) {
                    let plan = dialect::plan(Dialect::MySql, &statement, 0)?;
                    if !plan.sql.trim().is_empty() {
                        conn.query_drop(&plan.sql)?;
                    }
                }
                Ok(())
            }
        }
    }

    pub fn last_insert_rowid(&mut self) -> Result<i64> {
        match self {
            Self::Sqlite(conn) => Ok(conn.last_insert_rowid()),
            Self::Postgres(conn) => conn.run(|client| {
                let row = client.query_one("SELECT lastval()", &[]).map_err(|err| {
                    Error::other(format!(
                        "postgres has no last inserted row id: {err}\n\
                             The data layer must read ids with a RETURNING clause on this backend."
                    ))
                })?;
                Ok(row.get::<_, i64>(0))
            }),
            Self::MySql(conn) => {
                let row = conn.query_first::<u64, _>("SELECT LAST_INSERT_ID()")?;
                Ok(row.unwrap_or(0) as i64)
            }
        }
    }
}

// --- SQLite -------------------------------------------------------------

fn sqlite_value(value: &Value) -> rusqlite::types::Value {
    match value {
        Value::Null => rusqlite::types::Value::Null,
        Value::Integer(v) => rusqlite::types::Value::Integer(*v),
        Value::Real(v) => rusqlite::types::Value::Real(*v),
        Value::Text(v) => rusqlite::types::Value::Text(v.clone()),
        Value::Blob(v) => rusqlite::types::Value::Blob(v.clone()),
    }
}

fn sqlite_cell(value: rusqlite::types::ValueRef<'_>) -> Result<Value> {
    Ok(match value {
        rusqlite::types::ValueRef::Null => Value::Null,
        rusqlite::types::ValueRef::Integer(v) => Value::Integer(v),
        rusqlite::types::ValueRef::Real(v) => Value::Real(v),
        rusqlite::types::ValueRef::Text(bytes) => {
            Value::Text(String::from_utf8_lossy(bytes).into_owned())
        }
        rusqlite::types::ValueRef::Blob(bytes) => Value::Blob(bytes.to_vec()),
    })
}

// --- PostgreSQL ---------------------------------------------------------

type PgJob = Box<dyn FnOnce(&mut postgres::Client) + Send>;

/// A PostgreSQL client on its own thread.
pub struct PgConnection {
    jobs: Option<mpsc::Sender<PgJob>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PgConnection {
    fn open(url: &str) -> Result<Self> {
        let url = url.to_string();
        let (jobs, receiver) = mpsc::channel::<PgJob>();
        let (ready, ready_rx) = mpsc::channel::<Result<()>>();
        let thread = std::thread::Builder::new()
            .name("postgres-db".into())
            .spawn(move || {
                let mut client = match pg_connect(&url) {
                    Ok(client) => {
                        let _ = ready.send(Ok(()));
                        client
                    }
                    Err(err) => {
                        let _ = ready.send(Err(err));
                        return;
                    }
                };
                while let Ok(job) = receiver.recv() {
                    job(&mut client);
                }
            })
            .map_err(Error::Io)?;
        ready_rx
            .recv()
            .map_err(|_| Error::other("postgres connection thread stopped"))??;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    fn run<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut postgres::Client) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (tx, rx) = mpsc::channel();
        let jobs = self
            .jobs
            .as_ref()
            .ok_or_else(|| Error::other("postgres connection is closed"))?;
        jobs.send(Box::new(move |client| {
            let _ = tx.send(f(client));
        }))
        .map_err(|_| Error::other("postgres connection thread stopped"))?;
        rx.recv()
            .map_err(|_| Error::other("postgres connection thread stopped"))?
    }
}

impl Drop for PgConnection {
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn pg_connect(url: &str) -> Result<postgres::Client> {
    let mut config: postgres::Config = url
        .parse()
        .map_err(|err| Error::config(format!("invalid database URL: {err}")))?;
    config.application_name("nujijushi");
    // The connector is only consulted when the negotiated `sslmode` allows
    // TLS; `sslmode=disable` skips it, `prefer` falls back on failure.
    let client = config
        .connect(pg_tls())
        .map_err(|err| Error::config(format!("cannot connect to postgres: {err}")))?;
    Ok(client)
}

fn pg_tls() -> tokio_postgres_rustls::MakeRustlsConnect {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_postgres_rustls::MakeRustlsConnect::new(config)
}

fn pg_error(err: postgres::Error) -> Error {
    match err.as_db_error() {
        Some(db) => Error::Other(format!(
            "postgres error {:?}: {}{}",
            db.code(),
            db.message(),
            db.detail()
                .map(|detail| format!(" ({detail})"))
                .unwrap_or_default()
        )),
        None => Error::Other(format!("postgres error: {err}")),
    }
}

fn pg_refs(values: &[Value]) -> Vec<&(dyn postgres::types::ToSql + Sync)> {
    values
        .iter()
        .map(|value| value as &(dyn postgres::types::ToSql + Sync))
        .collect()
}

impl postgres::types::ToSql for Value {
    fn to_sql(
        &self,
        ty: &postgres::types::Type,
        out: &mut bytes::BytesMut,
    ) -> std::result::Result<postgres::types::IsNull, Box<dyn std::error::Error + Sync + Send>>
    {
        match self {
            Self::Null => Ok(postgres::types::IsNull::Yes),
            Self::Integer(v) => v.to_sql(ty, out),
            Self::Real(v) => v.to_sql(ty, out),
            Self::Text(v) => v.to_sql(ty, out),
            Self::Blob(v) => v.to_sql(ty, out),
        }
    }

    fn accepts(_ty: &postgres::types::Type) -> bool {
        true
    }

    postgres::types::to_sql_checked!();
}

fn pg_row(row: &postgres::Row) -> Result<Row> {
    let columns: Arc<Vec<String>> = Arc::new(
        row.columns()
            .iter()
            .map(|column| column.name().to_string())
            .collect(),
    );
    let mut values = Vec::with_capacity(columns.len());
    for idx in 0..columns.len() {
        values.push(pg_cell(row, idx)?);
    }
    Ok(Row::new(columns, values))
}

fn pg_cell(row: &postgres::Row, idx: usize) -> Result<Value> {
    let type_name = row.columns()[idx].type_().name();
    let err = |err: postgres::Error| Error::DbType(format!("column {idx} ({type_name}): {err}"));
    // SQL NULL has to be read through `Option<T>`; a plain `String` fails to
    // deserialize and would turn every nullable column into an error.
    let value = match type_name {
        "int2" => row
            .try_get::<_, Option<i16>>(idx)
            .map_err(err)?
            .map(|v| Value::Integer(i64::from(v))),
        "int4" => row
            .try_get::<_, Option<i32>>(idx)
            .map_err(err)?
            .map(|v| Value::Integer(i64::from(v))),
        "int8" => row
            .try_get::<_, Option<i64>>(idx)
            .map_err(err)?
            .map(Value::Integer),
        "oid" => row
            .try_get::<_, Option<u32>>(idx)
            .map_err(err)?
            .map(|v| Value::Integer(i64::from(v))),
        "bool" => row
            .try_get::<_, Option<bool>>(idx)
            .map_err(err)?
            .map(|v| Value::Integer(i64::from(v))),
        "float4" => row
            .try_get::<_, Option<f32>>(idx)
            .map_err(err)?
            .map(|v| Value::Real(f64::from(v))),
        "float8" => row
            .try_get::<_, Option<f64>>(idx)
            .map_err(err)?
            .map(Value::Real),
        "numeric" => match row.try_get::<_, Option<PgNumeric>>(idx).map_err(err)? {
            Some(numeric) => Some(numeric.into_value()?),
            None => None,
        },
        "text" | "varchar" | "bpchar" | "name" | "char" => row
            .try_get::<_, Option<String>>(idx)
            .map_err(err)?
            .map(Value::Text),
        "bytea" => row
            .try_get::<_, Option<Vec<u8>>>(idx)
            .map_err(err)?
            .map(Value::Blob),
        other => {
            return Err(Error::DbType(format!(
                "unsupported postgres column type {other} at index {idx}"
            )));
        }
    };
    Ok(value.unwrap_or(Value::Null))
}

/// PostgreSQL `numeric` arrives as a binary base-10000 bignum. Aggregates
/// (`SUM`, `AVG`) return it, so it has to be decoded to a number the readers
/// understand.
struct PgNumeric(Vec<u8>);

impl<'a> postgres::types::FromSql<'a> for PgNumeric {
    fn from_sql(
        _ty: &postgres::types::Type,
        raw: &'a [u8],
    ) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw.to_vec()))
    }

    fn accepts(ty: &postgres::types::Type) -> bool {
        ty.name() == "numeric"
    }
}

impl PgNumeric {
    fn into_value(self) -> Result<Value> {
        let raw = self.0;
        if raw.len() < 8 {
            return Err(Error::DbType("truncated numeric value".into()));
        }
        let digits_count = usize::from(u16::from_be_bytes([raw[0], raw[1]]));
        let weight = i16::from_be_bytes([raw[2], raw[3]]);
        let sign = u16::from_be_bytes([raw[4], raw[5]]);
        let scale = usize::from(u16::from_be_bytes([raw[6], raw[7]]));
        match sign {
            0x0000 | 0x4000 => {}
            0xC000 => return Ok(Value::Real(f64::NAN)),
            0xD000 => return Ok(Value::Real(f64::INFINITY)),
            0xF000 => return Ok(Value::Real(f64::NEG_INFINITY)),
            _ => return Err(Error::DbType(format!("invalid numeric sign {sign:#06x}"))),
        }
        if raw.len() < 8 + digits_count * 2 {
            return Err(Error::DbType("truncated numeric digits".into()));
        }
        let digit = |i: usize| -> u32 {
            let at = 8 + i * 2;
            u32::from(u16::from_be_bytes([raw[at], raw[at + 1]]))
        };
        let mut text = String::new();
        if sign == 0x4000 {
            text.push('-');
        }
        if weight < 0 {
            text.push('0');
        } else {
            for i in 0..=usize::try_from(weight).unwrap_or(0) {
                let d = if i < digits_count { digit(i) } else { 0 };
                if i == 0 {
                    text.push_str(&d.to_string());
                } else {
                    text.push_str(&format!("{d:04}"));
                }
            }
        }
        if scale > 0 {
            text.push('.');
            let mut written = 0;
            let mut idx = usize::try_from(weight + 1).unwrap_or(0);
            while written < scale {
                let d = if idx < digits_count { digit(idx) } else { 0 };
                for c in format!("{d:04}").chars() {
                    if written == scale {
                        break;
                    }
                    text.push(c);
                    written += 1;
                }
                idx += 1;
            }
        }
        if scale == 0
            && let Ok(value) = text.parse::<i64>()
        {
            return Ok(Value::Integer(value));
        }
        text.parse::<f64>()
            .map(Value::Real)
            .map_err(|_| Error::DbType(format!("cannot read numeric {text}")))
    }
}

// --- MySQL --------------------------------------------------------------

fn mysql_opts(url: &str) -> Result<mysql::Opts> {
    // The mysql crate rejects query parameters it does not know, so the
    // shared `sslmode` spelling is stripped here and applied to the options.
    let (url, sslmode) = strip_ssl_mode(url);
    let opts = mysql::Opts::from_url(&url)
        .map_err(|err| Error::config(format!("invalid database URL: {err}")))?;
    if opts.get_db_name().is_none() {
        return Err(Error::config(
            "mysql URL must name a database, e.g. mysql://user:pass@host/nujijushi",
        ));
    }
    let mode = sslmode.as_deref().unwrap_or("prefer");
    match mode {
        "disable" | "disabled" | "off" => Ok(opts),
        "prefer" | "allow" | "required" | "require" | "verify-ca" | "verify-full"
        | "verify-identity" => {
            let builder =
                mysql::OptsBuilder::from_opts(opts).ssl_opts(Some(mysql::SslOpts::default()));
            Ok(builder.into())
        }
        other => Err(Error::config(format!(
            "unknown sslmode {other:?} (use disable, prefer or require)"
        ))),
    }
}

fn strip_ssl_mode(url: &str) -> (String, Option<String>) {
    let Some((base, query)) = url.split_once('?') else {
        return (url.to_string(), None);
    };
    let mut kept = Vec::new();
    let mut ssl_mode = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key.eq_ignore_ascii_case("sslmode") || key.eq_ignore_ascii_case("ssl-mode") {
            ssl_mode = Some(value.to_ascii_lowercase());
        } else {
            kept.push(pair.to_string());
        }
    }
    let base = if kept.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept.join("&"))
    };
    (base, ssl_mode)
}

fn mysql_params(values: &[Value]) -> mysql::Params {
    let values = values
        .iter()
        .map(|value| match value {
            Value::Null => mysql::Value::NULL,
            Value::Integer(v) => mysql::Value::Int(*v),
            Value::Real(v) => mysql::Value::Double(*v),
            Value::Text(v) => mysql::Value::Bytes(v.as_bytes().to_vec()),
            Value::Blob(v) => mysql::Value::Bytes(v.clone()),
        })
        .collect();
    mysql::Params::Positional(values)
}

fn mysql_row(row: &mysql::Row) -> Result<Row> {
    let columns: Arc<Vec<String>> = Arc::new(
        row.columns_ref()
            .iter()
            .map(|column| column.name_str().into_owned())
            .collect(),
    );
    let mut values = Vec::with_capacity(columns.len());
    for (idx, column) in row.columns_ref().iter().enumerate() {
        let cell = match row.as_ref(idx) {
            Some(value) => mysql_cell(value, column.column_type())?,
            None => Value::Null,
        };
        values.push(cell);
    }
    Ok(Row::new(columns, values))
}

fn mysql_cell(value: &mysql::Value, kind: mysql::consts::ColumnType) -> Result<Value> {
    use mysql::consts::ColumnType::{MYSQL_TYPE_DECIMAL, MYSQL_TYPE_NEWDECIMAL};

    Ok(match value {
        mysql::Value::NULL => Value::Null,
        mysql::Value::Int(v) => Value::Integer(*v),
        mysql::Value::UInt(v) => Value::Integer(*v as i64),
        mysql::Value::Float(v) => Value::Real(f64::from(*v)),
        mysql::Value::Double(v) => Value::Real(*v),
        // SUM of integers (including CASE counts) arrives as a DECIMAL byte
        // string on MySQL. Decode by column type, not by guessing from text.
        mysql::Value::Bytes(bytes)
            if matches!(kind, MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL) =>
        {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| Error::DbType("invalid MySQL decimal bytes".into()))?;
            if let Ok(value) = text.parse::<i64>() {
                Value::Integer(value)
            } else {
                Value::Real(
                    text.parse()
                        .map_err(|_| Error::DbType("invalid MySQL decimal".into()))?,
                )
            }
        }
        mysql::Value::Bytes(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => Value::Text(text.to_string()),
            Err(_) => Value::Blob(bytes.clone()),
        },
        mysql::Value::Date(year, month, day, hour, minute, second, _) => Value::Text(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        )),
        mysql::Value::Time(neg, days, hours, minutes, seconds, _) => {
            let total = i64::from(*days) * 86_400
                + i64::from(*hours) * 3_600
                + i64::from(*minutes) * 60
                + i64::from(*seconds);
            Value::Integer(if *neg { -total } else { total })
        }
    })
}
