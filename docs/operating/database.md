# Database backends

nujijushi keeps all metadata (posts, media, tags, queue, jobs, mirrors, users)
in one SQL database. SQLite is the default and needs no setup. A PostgreSQL or
MySQL server can replace it when the archive lives on a shared machine, when
several operators work against one archive, or when backups are handled by an
existing database server.

## Choosing a backend

Set the URL in `config.toml`:

```toml
[database]
url = "postgres://nujijushi:secret@db.example.com:5432/nujijushi?sslmode=require"
```

or in the environment (it wins over the file):

```bash
export NUJIJUSHI_DATABASE_URL='mysql://nujijushi:secret@db.example.com:3306/nujijushi?sslmode=require'
```

| value | backend |
|---|---|
| unset | `$NUJIJUSHI_HOME/nujijushi.sqlite3` |
| `sqlite:archive.sqlite3` | a SQLite file, relative to the home directory |
| `sqlite:/srv/nujijushi/archive.sqlite3` | an absolute SQLite path |
| `postgres://…` or `postgresql://…` | PostgreSQL 14 or newer |
| `mysql://…` | MySQL 8.0 or newer |

Only one backend is used per installation. Every command, the admin UI, the bot
and the background worker read the same URL, so they always agree.

## PostgreSQL

Create the database and a role before the first start:

```bash
createdb nujijushi
```

The schema is applied automatically on first open (a fresh database gets the
complete baseline). TLS follows the `sslmode` query parameter: `disable`,
`prefer` (the default), `require`, `verify-ca`, `verify-full`. Certificates are
checked against the system's web PKI roots.

## MySQL

Create the database with an explicit charset before the first start:

```sql
CREATE DATABASE nujijushi CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
CREATE USER 'nujijushi'@'%' IDENTIFIED BY 'secret';
GRANT ALL PRIVILEGES ON nujijushi.* TO 'nujijushi'@'%';
```

The schema is applied automatically on first open. `sslmode` accepts the same
spellings as PostgreSQL (`disable`, `prefer`, `require`) and defaults to
`prefer`; `require` uses rustls and the system roots.

Three MySQL-specific limits are worth knowing:

* **Case-insensitive comparison.** Tables use `utf8mb4_0900_ai_ci`, so search
  and `LIKE` behave like SQLite's case-insensitive default, and unique keys
  (a channel alias, a watched URL) are case insensitive too.
* **Archive-only artist variants.** An author account is unique per
  `(source, account id)`. A source-only import whose account id differs from an
  existing author only by case or accents is merged into that author by the
  same unique key and cannot appear as a separate linkable account. Its source
  records still show up in the [Admin API](../using/admin-api.md).
* **700-character source URLs.** `watched_sources.url` is a `VARCHAR(700)` so
  its unique key fits MySQL's 3072-byte index limit. Longer feed URLs are
  rejected by the database.

## What changes with a server backend

The metadata store moves; the archive itself does not. Blobs, thumbnails and
staging files stay under `$NUJIJUSHI_HOME`, and the [storage mirrors](storage.md)
are unchanged.

A server backend also changes these behaviours:

* `nujijushi merge` and `nujijushi export --progress` build SQLite bundles with
  `VACUUM INTO` and attach one database file to another. They stay SQLite-only
  and report an error when a server backend is configured.
* `nujijushi export` still writes `posts.jsonl` and `channels.json`, but skips
  the `nujijushi.sqlite3` snapshot. For a full backup of a server-backed archive,
  stop its workers, save the archive directory, and take a database dump with
  `pg_dump` or `mysqldump`. The JSONL export covers saved posts only; it omits
  independent source metadata and is not a database backup.
* `nujijushi doctor` prints the backend it opened (credentials are redacted) and
  the schema version.
* The database is accessed through one connection behind a mutex, exactly like
  SQLite, so concurrent requests queue on the database. This is the same
  serialization the SQLite build always had.

## Schema and migrations

SQLite keeps its append-only migration history in `migrations/000N_*.sql`
(tracked with `PRAGMA user_version`). Server backends start from a baseline,
apply any pending numbered upgrades, and record each version in a
`schema_migrations` table:

```
migrations/postgres/0001_baseline.sql
migrations/mysql/0001_baseline.sql
```

Server schema version 2 adds artist tags and backfills the canonical AI-generated
tag, like SQLite migration 0032. Version 3 adds source records and links them to
existing saved posts, like SQLite migration 0033. Version 4 adds manually linked
artist accounts and makes identified archive-only accounts available for linking,
like SQLite migration 0034. Version 5 attaches watched feeds to artist
accounts and backfills the deterministic creator URLs, like SQLite migration
0035. Version 6 indexes job state by post for storage reclamation, like SQLite
migration 0036. Version 7 adds the per-channel queue shuffle setting, like SQLite
migration 0037. Version 8 adds the shared artist profile and ownership tables,
backfills one owner per existing artist group, and resolves artist tags and the
published-gallery artist filter through the new views, like SQLite migration 0038.
Version 9 adds the optional queue-depth pacing setting, like SQLite migration
0039. Version 10 is a data-only pass that backfills tags derived from stored post
and artist descriptions, like SQLite migration 0040.
A schema change that must also apply to server databases adds a new numbered
file to each directory. Renaming or editing an applied migration
is not an option for any backend.

## Troubleshooting

* `cannot connect to postgres` / `cannot connect to mysql`: check the host,
  port, credentials, and that the database exists. `nujijushi doctor` prints
  the same error the application saw.
* `this command only supports the SQLite database backend`: the command builds
  or attaches a SQLite file (`merge`, `export --progress`). Run it against a
  SQLite archive.
* An empty archive after switching backends means the URL is not the backend
  you think it is. `nujijushi doctor` shows the opened database.
