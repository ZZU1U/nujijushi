//! SQL dialect translation.
//!
//! The data layer writes one SQL string (`?1` placeholders, SQLite-flavoured
//! upserts) and every backend compiles it through [`plan`]. The translation is
//! deliberately a small, audited set of rewrites, not a general SQL parser:
//!
//! * numbered `?N` placeholders become `$N` (PostgreSQL) or positional `?`
//!   (MySQL, which has no numbered parameters),
//! * `INSERT OR IGNORE` becomes `INSERT IGNORE` (MySQL) or gains
//!   `ON CONFLICT DO NOTHING` (PostgreSQL),
//! * `ON CONFLICT (…) DO UPDATE SET x = excluded.x` becomes MySQL's
//!   `ON DUPLICATE KEY UPDATE x = VALUES(x)`,
//! * `GROUP_CONCAT(x, ',')` becomes PostgreSQL's `string_agg(x, ',')`.
//!
//! Anything outside that list is written portably in the query itself, or
//! branched on [`Dialect`] at the call site.

use crate::error::{Error, Result};

/// SQL flavour of a live connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
    MySql,
}

impl Dialect {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::MySql => "mysql",
        }
    }

    pub fn is_sqlite(self) -> bool {
        matches!(self, Self::Sqlite)
    }

    /// `CAST(expr AS <type>)` for a text cast. MySQL rejects `TEXT` here and
    /// uses `CHAR`; PostgreSQL's `CHAR` is blank-padded, so it must be `TEXT`.
    pub fn as_text(self, expr: &str) -> String {
        match self {
            Self::MySql => format!("CAST({expr} AS CHAR)"),
            _ => format!("CAST({expr} AS TEXT)"),
        }
    }

    /// `CAST(expr AS <type>)` for an integer cast.
    pub fn as_int(self, expr: &str) -> String {
        match self {
            Self::MySql => format!("CAST({expr} AS SIGNED)"),
            Self::Postgres => format!("CAST({expr} AS BIGINT)"),
            Self::Sqlite => format!("CAST({expr} AS INTEGER)"),
        }
    }

    /// Case-insensitive match operator. PostgreSQL's `LIKE` is case-sensitive;
    /// the other backends default to a case-insensitive collation for ASCII.
    pub fn like(self) -> &'static str {
        match self {
            Self::Postgres => "ILIKE",
            _ => "LIKE",
        }
    }

    /// A boolean expression that is true when `expr` is a non-empty run of
    /// digits, used to read numeric job payloads without a cast that could fail.
    pub fn integer_like(self, expr: &str) -> String {
        match self {
            Self::Sqlite => format!("({expr} NOT GLOB '*[^0-9]*' AND {expr} <> '')"),
            Self::Postgres => format!("({expr} ~ '^[0-9]+$')"),
            Self::MySql => format!("({expr} REGEXP '^[0-9]+$')"),
        }
    }

    /// Reads one integer field out of a JSON text column.
    pub fn json_int(self, expr: &str, key: &str) -> String {
        match self {
            Self::Sqlite => format!("json_extract({expr}, '$.{key}')"),
            Self::Postgres => format!("CAST(CAST({expr} AS jsonb) ->> '{key}' AS BIGINT)"),
            Self::MySql => format!("CAST(JSON_EXTRACT({expr}, '$.{key}') AS SIGNED)"),
        }
    }

    /// `ESCAPE` clause matching [`Dialect::like`]'s escaping with a backslash.
    /// MySQL string literals need the backslash doubled.
    pub fn like_escape(self) -> &'static str {
        match self {
            Self::MySql => "ESCAPE '\\\\'",
            _ => "ESCAPE '\\'",
        }
    }

    /// `LIMIT` value meaning "no limit".
    pub fn limit_all(self) -> &'static str {
        match self {
            Self::Sqlite => "-1",
            Self::Postgres => "ALL",
            Self::MySql => "18446744073709551615",
        }
    }

    /// Identifier quoting, for names that are reserved words somewhere.
    pub fn quote(self, ident: &str) -> String {
        match self {
            Self::MySql => format!("`{ident}`"),
            _ => format!("\"{ident}\""),
        }
    }
}

/// One compiled statement: the dialect-specific SQL plus, for each placeholder
/// occurrence in `sql`, the zero-based index of the value to bind there.
#[derive(Clone, Debug)]
pub struct Plan {
    pub sql: String,
    /// `bindings[i]` is the value for the i-th placeholder in `sql`.
    pub bindings: Vec<usize>,
    /// Highest `?N` used by the statement (0 when it takes no parameters).
    pub param_count: usize,
}

impl Plan {
    /// Values in placeholder order. Missing values bind as NULL, matching
    /// SQLite's treatment of an unbound numbered parameter.
    pub fn bind_values(&self, values: &[super::Value]) -> Vec<super::Value> {
        self.bindings
            .iter()
            .map(|idx| values.get(*idx).cloned().unwrap_or(super::Value::Null))
            .collect()
    }
}

/// Compile one statement for `dialect`.
pub fn plan(dialect: Dialect, sql: &str, params: usize) -> Result<Plan> {
    let sql = match dialect {
        Dialect::Sqlite => sql.to_string(),
        Dialect::Postgres => rewrite_for_postgres(sql)?,
        Dialect::MySql => rewrite_for_mysql(sql)?,
    };
    let (sql, mut bindings, param_count) = rewrite_placeholders(dialect, &sql)?;
    // SQLite and PostgreSQL bind by parameter number, so a repeated `?1`
    // appears once in the value list. MySQL has positional parameters only and
    // needs one value per placeholder occurrence.
    if dialect != Dialect::MySql {
        bindings = (0..param_count).collect();
    }
    if params > param_count {
        return Err(Error::invalid(format!(
            "{} statement takes {param_count} parameter(s) but {} were supplied",
            dialect.name(),
            params
        )));
    }
    let sql = if dialect.is_sqlite() {
        sql
    } else {
        sql.trim_end().trim_end_matches(';').trim_end().to_string()
    };
    Ok(Plan {
        sql,
        bindings,
        param_count,
    })
}

// --- statement rewrites -------------------------------------------------

fn rewrite_for_postgres(sql: &str) -> Result<String> {
    let out = rewrite_insert_or_ignore(sql, Dialect::Postgres);
    let out = rewrite_group_concat(&out, Dialect::Postgres);
    rewrite_calls(Dialect::Postgres, &out)
}

fn rewrite_for_mysql(sql: &str) -> Result<String> {
    let out = rewrite_insert_or_ignore(sql, Dialect::MySql);
    let out = rewrite_group_concat(&out, Dialect::MySql);
    let out = rewrite_upsert(&out)?;
    let out = replace_ci(&out, "is not distinct from", "<=>");
    rewrite_calls(Dialect::MySql, &out)
}

/// SQLite functions that do not exist on the other backends.
///
/// * `julianday(x)` becomes an epoch-seconds expression, so its results stay
///   comparable and still read as a number (`MAX(...)`, `BETWEEN`, `ORDER BY`),
/// * `CAST(expr AS TEXT|INTEGER)` becomes the backend's spelling (`CHAR` and
///   `SIGNED` on MySQL, `BIGINT` on PostgreSQL so ids keep their width).
fn rewrite_calls(dialect: Dialect, sql: &str) -> Result<String> {
    let sql = rewrite_call(sql, "unixepoch", |_| match dialect {
        Dialect::Postgres => "CAST(EXTRACT(EPOCH FROM now()) AS BIGINT)".to_string(),
        Dialect::MySql => "UNIX_TIMESTAMP()".to_string(),
        Dialect::Sqlite => "unixepoch()".to_string(),
    })?;
    let sql = rewrite_call(&sql, "julianday", |inner| match dialect {
        // The inner cast pins a parameter's type to text: without it
        // PostgreSQL infers `$n` as timestamptz and rejects our text binding.
        Dialect::Postgres => {
            format!("(EXTRACT(EPOCH FROM CAST(CAST({inner} AS TEXT) AS TIMESTAMPTZ)))")
        }
        Dialect::MySql => {
            format!("(UNIX_TIMESTAMP(CAST(SUBSTRING({inner}, 1, 19) AS DATETIME)))")
        }
        Dialect::Sqlite => format!("julianday({inner})"),
    })?;
    let sql = rewrite_casts(dialect, &sql)?;
    rewrite_scalars(dialect, &sql)
}

/// SQLite spells the two-argument `MIN(a, b)` / `MAX(a, b)` with the aggregate
/// names; PostgreSQL and MySQL call them `LEAST` / `GREATEST`. One-argument
/// aggregates are left alone.
fn rewrite_scalars(dialect: Dialect, sql: &str) -> Result<String> {
    if dialect == Dialect::Sqlite {
        return Ok(sql.to_string());
    }
    let mut out = sql.to_string();
    let mut search_from = 0;
    while let Some((at, name, replacement_name)) = ["min(", "max("]
        .iter()
        .filter_map(|name| {
            find_ci(&out[search_from..], name).map(|at| {
                (
                    search_from + at,
                    *name,
                    if *name == "min(" { "LEAST" } else { "GREATEST" },
                )
            })
        })
        .min_by_key(|(at, _, _)| *at)
    {
        // Only a standalone function name: `admin(` is not `min(`.
        let starts_ident = out[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if starts_ident {
            search_from = at + name.len();
            continue;
        }
        let open = at + name.len() - 1;
        let Some(close) = matching_paren(&out, open) else {
            return Err(Error::other(format!("unbalanced {name} in SQL")));
        };
        let inner = out[open + 1..close].to_string();
        if !has_top_level_comma(&inner) {
            search_from = close + 1;
            continue;
        }
        let inner = rewrite_scalars(dialect, &inner)?;
        let replacement = format!("{replacement_name}({inner})");
        out.replace_range(at..=close, &replacement);
        search_from = at + replacement.len();
    }
    Ok(out)
}

fn has_top_level_comma(text: &str) -> bool {
    let mut depth = 0i32;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// ASCII case-insensitive replacement of every occurrence.
fn replace_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(haystack.len());
    let mut rest = haystack;
    loop {
        match find_ci(rest, needle) {
            Some(at) => {
                out.push_str(&rest[..at]);
                out.push_str(replacement);
                rest = &rest[at + needle.len()..];
            }
            None => {
                out.push_str(rest);
                return out;
            }
        }
    }
}

/// Replace every `name(...)` call with `f(argument)`.
fn rewrite_call(sql: &str, name: &str, f: impl Fn(&str) -> String) -> Result<String> {
    let needle = format!("{name}(");
    let mut out = sql.to_string();
    let mut search_from = 0;
    while let Some(at) = find_ci(&out[search_from..], &needle) {
        let start = search_from + at;
        let open = start + name.len();
        let close = matching_paren(&out, open)
            .ok_or_else(|| Error::other(format!("unbalanced {name}( in SQL")))?;
        let inner = out[open + 1..close].to_string();
        let replacement = f(&inner);
        out.replace_range(start..=close, &replacement);
        search_from = start + replacement.len();
    }
    Ok(out)
}

/// `CAST(expr AS type)` with the backend's type spelling.
fn rewrite_casts(dialect: Dialect, sql: &str) -> Result<String> {
    let mut out = sql.to_string();
    let mut search_from = 0;
    while let Some(at) = find_ci(&out[search_from..], "cast(") {
        let start = search_from + at;
        let open = start + 4;
        let close =
            matching_paren(&out, open).ok_or_else(|| Error::other("unbalanced CAST( in SQL"))?;
        let inner = &out[open + 1..close];
        let Some(as_at) = last_top_level_ci(inner, " as ") else {
            search_from = close + 1;
            continue;
        };
        let expression = inner[..as_at].trim().to_string();
        let type_name = inner[as_at + 4..].trim().to_ascii_uppercase();
        let expression = rewrite_casts(dialect, &expression)?;
        let mapped = match (dialect, type_name.as_str()) {
            (Dialect::MySql, "TEXT") => "CHAR".to_string(),
            (Dialect::MySql, "INTEGER") => "SIGNED".to_string(),
            (Dialect::Postgres, "INTEGER") => "BIGINT".to_string(),
            (Dialect::Postgres, "TEXT") => "TEXT".to_string(),
            _ => type_name,
        };
        let replacement = format!("CAST({expression} AS {mapped})");
        out.replace_range(start..=close, &replacement);
        search_from = start + replacement.len();
    }
    Ok(out)
}

/// Index of the `)` matching the `(` at `open`.
fn matching_paren(sql: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in sql[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Last case-insensitive occurrence of `needle` outside parentheses.
fn last_top_level_ci(haystack: &str, needle: &str) -> Option<usize> {
    let hay = haystack.as_bytes();
    let target = needle.as_bytes();
    let mut depth = 0i32;
    let mut found = None;
    let mut i = 0;
    while i < hay.len() {
        match hay[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth == 0
            && i + target.len() <= hay.len()
            && hay[i..i + target.len()].eq_ignore_ascii_case(target)
        {
            found = Some(i);
        }
        i += 1;
    }
    found
}

const INSERT_OR_IGNORE: &str = "insert or ignore into";
const INSERT_INTO: &str = "insert into";

/// `INSERT OR IGNORE INTO …` → `INSERT IGNORE INTO …` / `INSERT INTO … ON CONFLICT DO NOTHING`.
fn rewrite_insert_or_ignore(sql: &str, dialect: Dialect) -> String {
    let Some(start) = find_ci(sql, INSERT_OR_IGNORE) else {
        return sql.to_string();
    };
    let end = start + INSERT_OR_IGNORE.len();
    let mut out = String::with_capacity(sql.len() + 24);
    out.push_str(&sql[..start]);
    match dialect {
        Dialect::MySql => {
            out.push_str("INSERT IGNORE INTO");
            out.push_str(&sql[end..]);
            out
        }
        Dialect::Postgres => {
            // PostgreSQL attaches the conflict policy to the end of the
            // statement, before a RETURNING clause when there is one.
            out.push_str("INSERT INTO");
            out.push_str(&sql[end..]);
            let at = returning_offset(&out).unwrap_or(out.len());
            out.insert_str(at, " ON CONFLICT DO NOTHING ");
            normalize_spaces(&out)
        }
        Dialect::Sqlite => sql.to_string(),
    }
}

/// `ON CONFLICT (cols) DO NOTHING|DO UPDATE SET …excluded.col…` → MySQL form.
fn rewrite_upsert(sql: &str) -> Result<String> {
    let Some(conflict_at) = find_ci(sql, "on conflict") else {
        return Ok(sql.to_string());
    };
    let rest = &sql[conflict_at + "on conflict".len()..];
    let target_end = conflict_target_end(rest);
    let after_target = &rest[target_end..];
    let clause = after_target.trim_start();

    if starts_ci(clause, "do nothing") {
        // INSERT … ON CONFLICT DO NOTHING → INSERT IGNORE.
        let Some(insert_at) = find_ci(&sql[..conflict_at], INSERT_INTO) else {
            return Err(Error::other(format!(
                "ON CONFLICT DO NOTHING on a non-INSERT statement: {sql}"
            )));
        };
        let tail = &clause["do nothing".len()..];
        let mut out = String::with_capacity(sql.len());
        out.push_str(&sql[..insert_at]);
        out.push_str("INSERT IGNORE INTO");
        out.push_str(&sql[insert_at + INSERT_INTO.len()..conflict_at]);
        out.push_str(tail);
        return Ok(normalize_spaces(&out));
    }

    let Some(set_at) = find_ci(clause, "do update set") else {
        return Err(Error::other(format!(
            "cannot translate upsert clause to MySQL: {sql}"
        )));
    };
    let assignments = &clause[set_at + "do update set".len()..];
    if find_ci(assignments, " where ").is_some() {
        return Err(Error::other(format!(
            "MySQL has no conditional ON DUPLICATE KEY UPDATE: {sql}"
        )));
    }
    // PostgreSQL needs `authors.name` to disambiguate the existing row from
    // `excluded`; MySQL rejects the table qualifier in this clause.
    let assignments = match insert_target(&sql[..conflict_at]) {
        Some(table) => replace_ci(assignments, &format!("{table}."), ""),
        None => assignments.to_string(),
    };
    let mut out = String::with_capacity(sql.len());
    out.push_str(&sql[..conflict_at]);
    out.push_str("ON DUPLICATE KEY UPDATE ");
    out.push_str(&rewrite_excluded(&assignments));
    Ok(normalize_spaces(&out))
}

/// `excluded.col` → `VALUES(col)` (MySQL 8 still accepts `VALUES()` in the
/// duplicate-key clause).
fn rewrite_excluded(assignments: &str) -> String {
    let mut out = String::with_capacity(assignments.len());
    let mut rest = assignments;
    while let Some(at) = find_ci(rest, "excluded.") {
        out.push_str(&rest[..at]);
        let after = &rest[at + "excluded.".len()..];
        let len = after
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_')
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0);
        out.push_str("VALUES(");
        out.push_str(&after[..len]);
        out.push(')');
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

/// Table name of an `INSERT INTO <table>` statement prefix.
fn insert_target(sql: &str) -> Option<String> {
    let at = find_ci(sql, "insert into")? + "insert into".len();
    let rest = sql[at..].trim_start();
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '(')
        .unwrap_or(rest.len());
    let name = rest[..end].trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// `GROUP_CONCAT(x, ',')` → `string_agg(x, ',')`.
fn rewrite_group_concat(sql: &str, dialect: Dialect) -> String {
    if dialect != Dialect::Postgres {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len());
    let mut rest = sql;
    while let Some(at) = find_ci(rest, "group_concat(") {
        out.push_str(&rest[..at]);
        out.push_str("string_agg(");
        rest = &rest[at + "group_concat(".len()..];
    }
    out.push_str(rest);
    out
}

/// Offset just past the conflict target (`(cols)` or `ON CONSTRAINT name`),
/// relative to `rest`, which starts right after `ON CONFLICT`.
fn conflict_target_end(rest: &str) -> usize {
    let trimmed_start = rest.len() - rest.trim_start().len();
    let rest_trimmed = &rest[trimmed_start..];
    if starts_ci(rest_trimmed, "on constraint") {
        let after = &rest_trimmed["on constraint".len()..];
        let mut len = 0;
        for (i, c) in after.char_indices() {
            if c.is_whitespace() {
                len = i;
                break;
            }
            len = i + c.len_utf8();
        }
        return trimmed_start + "on constraint".len() + len;
    }
    if !rest_trimmed.starts_with('(') {
        return trimmed_start;
    }
    let mut depth = 0usize;
    for (i, c) in rest_trimmed.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return trimmed_start + i + 1;
                }
            }
            _ => {}
        }
    }
    trimmed_start
}

fn returning_offset(sql: &str) -> Option<usize> {
    find_ci(sql, " returning ")
}

// --- placeholder rewriting ---------------------------------------------

fn rewrite_placeholders(dialect: Dialect, sql: &str) -> Result<(String, Vec<usize>, usize)> {
    let mut out = String::with_capacity(sql.len() + 16);
    let mut bindings = Vec::new();
    let mut highest = 0usize;
    let mut chars = sql.char_indices().peekable();

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        Single,
        Double,
        Backtick,
        LineComment,
        BlockComment,
    }
    let mut state = State::Normal;
    while let Some((_, c)) = chars.next() {
        let mut push_char = true;
        match state {
            State::Normal => {
                let next = chars.peek().map(|(_, c)| *c);
                match c {
                    '\'' => state = State::Single,
                    '"' => state = State::Double,
                    '`' => state = State::Backtick,
                    '-' if next == Some('-') => {
                        state = State::LineComment;
                        out.push(c);
                        out.push(chars.next().map(|(_, c)| c).unwrap_or('-'));
                        push_char = false;
                    }
                    '/' if next == Some('*') => {
                        state = State::BlockComment;
                        out.push(c);
                        out.push(chars.next().map(|(_, c)| c).unwrap_or('*'));
                        push_char = false;
                    }
                    '?' => {
                        // Numbered (`?12`) or positional (`?`).
                        let mut digits = String::new();
                        while let Some((_, d)) = chars.peek().copied() {
                            if d.is_ascii_digit() {
                                digits.push(d);
                                chars.next();
                            } else {
                                break;
                            }
                        }
                        let number = if digits.is_empty() {
                            highest + 1
                        } else {
                            digits
                                .parse::<usize>()
                                .map_err(|_| Error::invalid(format!("bad placeholder ?{digits}")))?
                        };
                        highest = highest.max(number);
                        bindings.push(number - 1);
                        match dialect {
                            Dialect::Sqlite => {
                                out.push('?');
                                out.push_str(&number.to_string());
                            }
                            Dialect::Postgres => {
                                out.push('$');
                                out.push_str(&number.to_string());
                            }
                            Dialect::MySql => out.push('?'),
                        }
                        push_char = false;
                    }
                    _ => {}
                }
            }
            State::Single => {
                if c == '\'' {
                    // `''` escapes a quote inside a literal.
                    if chars.peek().map(|(_, c)| *c) == Some('\'') {
                        out.push(c);
                        out.push(chars.next().map(|(_, c)| c).unwrap_or('\''));
                        push_char = false;
                    } else {
                        state = State::Normal;
                    }
                } else if c == '\\' && dialect == Dialect::MySql {
                    // MySQL string literals use backslash escapes; keep the
                    // next character inside the literal. SQLite and PostgreSQL
                    // treat a backslash as a plain character (`ESCAPE '\'`).
                    out.push(c);
                    if let Some((_, next)) = chars.next() {
                        out.push(next);
                    }
                    push_char = false;
                }
            }
            State::Double | State::Backtick => {
                let quote = if state == State::Double { '"' } else { '`' };
                if c == quote {
                    if chars.peek().map(|(_, c)| *c) == Some(quote) {
                        out.push(c);
                        out.push(chars.next().map(|(_, c)| c).unwrap_or(quote));
                        push_char = false;
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::LineComment => {
                if c == '\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                if c == '*' && chars.peek().map(|(_, c)| *c) == Some('/') {
                    out.push(c);
                    out.push(chars.next().map(|(_, c)| c).unwrap_or('/'));
                    push_char = false;
                    state = State::Normal;
                }
            }
        }
        if push_char {
            out.push(c);
        }
    }
    Ok((out, bindings, highest))
}

/// Drops a trailing `RETURNING …` clause (MySQL has none; the caller reads
/// `LAST_INSERT_ID()` instead).
pub fn strip_returning(sql: &str) -> String {
    match find_ci(sql, " returning ") {
        Some(at) => sql[..at].trim_end().to_string(),
        None => sql.to_string(),
    }
}

/// Splits a multi-statement batch into individual statements, respecting
/// string literals and comments. Used by the MySQL backend, which executes one
/// statement per round trip.
pub fn split_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = sql.chars().peekable();
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        Single,
        Double,
        Backtick,
        LineComment,
        BlockComment,
    }
    let mut state = State::Normal;
    while let Some(c) = chars.next() {
        match state {
            State::Normal => match c {
                '\'' => {
                    state = State::Single;
                    current.push(c);
                }
                '"' => {
                    state = State::Double;
                    current.push(c);
                }
                '`' => {
                    state = State::Backtick;
                    current.push(c);
                }
                '-' if chars.peek() == Some(&'-') => {
                    state = State::LineComment;
                    current.push(c);
                    current.push(chars.next().unwrap_or('-'));
                }
                '/' if chars.peek() == Some(&'*') => {
                    state = State::BlockComment;
                    current.push(c);
                    current.push(chars.next().unwrap_or('*'));
                }
                ';' => {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_string());
                    }
                    current.clear();
                }
                _ => current.push(c),
            },
            State::Single => {
                current.push(c);
                if c == '\'' {
                    if chars.peek() == Some(&'\'') {
                        current.push(chars.next().unwrap_or('\''));
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::Double => {
                current.push(c);
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        current.push(chars.next().unwrap_or('"'));
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::Backtick => {
                current.push(c);
                if c == '`' {
                    if chars.peek() == Some(&'`') {
                        current.push(chars.next().unwrap_or('`'));
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::LineComment => {
                current.push(c);
                if c == '\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                current.push(c);
                if c == '*' && chars.peek() == Some(&'/') {
                    current.push(chars.next().unwrap_or('/'));
                    state = State::Normal;
                }
            }
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

// --- small helpers ------------------------------------------------------

/// ASCII case-insensitive substring search, returning the byte offset.
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let hay = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .find(|start| hay[*start..*start + needle.len()].eq_ignore_ascii_case(needle))
}

fn starts_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn normalize_spaces(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut last_space = false;
    for c in sql.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(dialect: Dialect, sql: &str, params: usize) -> String {
        plan(dialect, sql, params).unwrap().sql
    }

    #[test]
    fn numbered_placeholders_become_dollar_parameters() {
        let plan = plan(
            Dialect::Postgres,
            "SELECT * FROM posts WHERE id = ?1 AND state = ?2",
            2,
        )
        .unwrap();
        assert_eq!(plan.sql, "SELECT * FROM posts WHERE id = $1 AND state = $2");
        assert_eq!(plan.bindings, vec![0, 1]);
    }

    #[test]
    fn mysql_placeholders_repeat_reused_values() {
        let plan = plan(
            Dialect::MySql,
            "SELECT * FROM channels WHERE lower(alias) = ?1 OR id = ?1",
            1,
        )
        .unwrap();
        assert_eq!(
            plan.sql,
            "SELECT * FROM channels WHERE lower(alias) = ? OR id = ?"
        );
        assert_eq!(plan.bindings, vec![0, 0]);
    }

    #[test]
    fn sqlite_keeps_numbered_placeholders() {
        let plan = plan(Dialect::Sqlite, "SELECT ?1, ?2", 2).unwrap();
        assert_eq!(plan.sql, "SELECT ?1, ?2");
        assert_eq!(plan.bindings, vec![0, 1]);
    }

    #[test]
    fn placeholders_inside_literals_and_identifiers_are_left_alone() {
        let sql = "SELECT '?1', `?2`, x FROM t WHERE id = ?1 AND note = 'it''s ?3'";
        let plan = plan(Dialect::Postgres, sql, 1).unwrap();
        assert_eq!(
            plan.sql,
            "SELECT '?1', `?2`, x FROM t WHERE id = $1 AND note = 'it''s ?3'"
        );
        assert_eq!(plan.bindings, vec![0]);
    }

    #[test]
    fn missing_parameters_bind_as_null_on_mysql() {
        let plan = plan(Dialect::MySql, "SELECT ?1, ?2", 1).unwrap();
        assert_eq!(plan.bindings, vec![0, 1]);
        let values = plan.bind_values(&[crate::db::sql::Value::Integer(7)]);
        assert_eq!(values[0], crate::db::sql::Value::Integer(7));
        assert_eq!(values[1], crate::db::sql::Value::Null);
    }

    #[test]
    fn insert_or_ignore_becomes_insert_ignore_on_mysql() {
        assert_eq!(
            planned(
                Dialect::MySql,
                "INSERT OR IGNORE INTO tags (name) VALUES (?1)",
                1
            ),
            "INSERT IGNORE INTO tags (name) VALUES (?)"
        );
    }

    #[test]
    fn insert_or_ignore_becomes_on_conflict_on_postgres() {
        assert_eq!(
            planned(
                Dialect::Postgres,
                "INSERT OR IGNORE INTO tags (name) VALUES (?1)",
                1
            ),
            "INSERT INTO tags (name) VALUES ($1) ON CONFLICT DO NOTHING"
        );
    }

    #[test]
    fn insert_or_ignore_keeps_returning_last_on_postgres() {
        let out = planned(
            Dialect::Postgres,
            "INSERT OR IGNORE INTO channels (title) VALUES (?1) RETURNING id",
            1,
        );
        assert_eq!(
            out,
            "INSERT INTO channels (title) VALUES ($1) ON CONFLICT DO NOTHING RETURNING id"
        );
    }

    #[test]
    fn upsert_translates_to_mysql_duplicate_key_update() {
        let out = planned(
            Dialect::MySql,
            "INSERT INTO posts (source, source_id, title) VALUES (?1, ?2, ?3)
             ON CONFLICT (source, source_id) DO UPDATE SET
                 title = excluded.title,
                 updated_at = excluded.updated_at",
            3,
        );
        assert_eq!(
            out,
            "INSERT INTO posts (source, source_id, title) VALUES (?, ?, ?) \
             ON DUPLICATE KEY UPDATE title = VALUES(title), updated_at = VALUES(updated_at)"
        );
    }

    #[test]
    fn upsert_do_nothing_translates_to_insert_ignore() {
        let out = planned(
            Dialect::MySql,
            "INSERT INTO tags (name) VALUES (?1) ON CONFLICT (name) DO NOTHING",
            1,
        );
        assert_eq!(out, "INSERT IGNORE INTO tags (name) VALUES (?)");
    }

    #[test]
    fn upsert_do_nothing_without_target_is_portable() {
        let out = planned(
            Dialect::MySql,
            "INSERT INTO watched_items (watch_id, source_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            2,
        );
        assert_eq!(
            out,
            "INSERT IGNORE INTO watched_items (watch_id, source_id) VALUES (?, ?)"
        );
    }

    #[test]
    fn postgres_keeps_standard_upserts() {
        let sql = "INSERT INTO tags (name) VALUES (?1) ON CONFLICT (name) DO UPDATE SET display = excluded.display";
        assert_eq!(
            planned(Dialect::Postgres, sql, 1),
            "INSERT INTO tags (name) VALUES ($1) ON CONFLICT (name) DO UPDATE SET display = excluded.display"
        );
    }

    #[test]
    fn mysql_upsert_strips_the_target_table_qualifier() {
        let out = planned(
            Dialect::MySql,
            "INSERT INTO users (tg_id, username) VALUES (?1, ?2)
             ON CONFLICT (tg_id) DO UPDATE SET username = COALESCE(excluded.username, users.username)",
            2,
        );
        assert_eq!(
            out,
            "INSERT INTO users (tg_id, username) VALUES (?, ?) \
             ON DUPLICATE KEY UPDATE username = COALESCE(VALUES(username), username)"
        );
    }

    #[test]
    fn conditional_upsert_is_reported_not_silently_changed() {
        let err = plan(
            Dialect::MySql,
            "INSERT INTO t (name) VALUES (?1) ON CONFLICT (name) DO UPDATE SET x = excluded.x WHERE excluded.x > t.x",
            1,
        )
        .unwrap_err();
        assert!(format!("{err}").contains("ON DUPLICATE KEY UPDATE"));
    }

    #[test]
    fn group_concat_becomes_string_agg_on_postgres() {
        assert_eq!(
            planned(
                Dialect::Postgres,
                "SELECT GROUP_CONCAT(alias, ',') FROM channels",
                0
            ),
            "SELECT string_agg(alias, ',') FROM channels"
        );
    }

    #[test]
    fn trailing_semicolon_is_dropped_for_servers() {
        assert_eq!(planned(Dialect::Postgres, "SELECT 1;", 0), "SELECT 1");
        assert_eq!(planned(Dialect::MySql, "SELECT 1; ", 0), "SELECT 1");
        assert_eq!(planned(Dialect::Sqlite, "SELECT 1;", 0), "SELECT 1;");
    }

    #[test]
    fn too_many_parameters_is_an_error() {
        assert!(plan(Dialect::Postgres, "SELECT 1", 2).is_err());
    }

    #[test]
    fn batches_split_on_top_level_semicolons_only() {
        let parts =
            split_statements("CREATE TABLE a (x TEXT DEFAULT ';');\n-- ;\nCREATE TABLE b (y INT);");
        assert_eq!(parts.len(), 2);
        assert!(parts[0].contains("DEFAULT ';'"));
        assert!(parts[1].starts_with("-- ;"));
    }

    #[test]
    fn scalar_min_and_max_become_least_and_greatest() {
        assert_eq!(
            planned(Dialect::Postgres, "SELECT MAX(count - 1, 0)", 0),
            "SELECT GREATEST(count - 1, 0)"
        );
        assert_eq!(
            planned(Dialect::MySql, "SELECT MIN(3600, 15 * MIN(attempts, 8))", 0),
            "SELECT LEAST(3600, 15 * LEAST(attempts, 8))"
        );
        // One-argument aggregates are not touched.
        assert_eq!(
            planned(Dialect::Postgres, "SELECT MAX(sent_at) FROM queue", 0),
            "SELECT MAX(sent_at) FROM queue"
        );
        // SQLite already understands the aggregate spelling as a scalar.
        assert_eq!(
            planned(Dialect::Sqlite, "SELECT MAX(count - 1, 0)", 0),
            "SELECT MAX(count - 1, 0)"
        );
    }

    #[test]
    fn sqlite_date_functions_become_epoch_expressions() {
        assert_eq!(
            planned(
                Dialect::Postgres,
                "SELECT MAX(julianday(sent_at)) FROM sends",
                0
            ),
            "SELECT MAX((EXTRACT(EPOCH FROM CAST(CAST(sent_at AS TEXT) AS TIMESTAMPTZ)))) FROM sends"
        );
        assert_eq!(
            planned(Dialect::MySql, "SELECT unixepoch()", 0),
            "SELECT UNIX_TIMESTAMP()"
        );
    }

    #[test]
    fn returning_is_stripped_for_mysql_fallbacks() {
        assert_eq!(
            strip_returning("INSERT INTO t (a) VALUES (?1) RETURNING id"),
            "INSERT INTO t (a) VALUES (?1)"
        );
        assert_eq!(
            strip_returning("INSERT INTO t (a) VALUES (?1)"),
            "INSERT INTO t (a) VALUES (?1)"
        );
    }

    #[test]
    fn casts_follow_the_dialect() {
        assert_eq!(Dialect::MySql.as_text("x"), "CAST(x AS CHAR)");
        assert_eq!(Dialect::Postgres.as_text("x"), "CAST(x AS TEXT)");
        assert_eq!(Dialect::MySql.as_int("x"), "CAST(x AS SIGNED)");
        assert_eq!(Dialect::Postgres.as_int("x"), "CAST(x AS BIGINT)");
        assert_eq!(Dialect::Sqlite.as_int("x"), "CAST(x AS INTEGER)");
    }
}
