//! PostgreSQL: connecting and the migrations in `crates/retreat_site/migrations/` (compiled in).
//! Every schema change is a new migration file named `<YYYYMMDDNNNNNN>_<what>.sql`; never edit an
//! applied one. The service runs pending migrations at start (`run_migrations`).

use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

/// The migrations of this build.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Opens a pool to `database_url` (`postgres://user@host:port/database`).
pub async fn connect(database_url: &str) -> Result<PgPool, String> {
    PgPoolOptions::new().max_connections(5).connect(database_url).await.map_err(|error| {
        format!(
            "cannot connect to PostgreSQL at {}: {error}. Check that the server runs and the URL is right.",
            redact_password(database_url)
        )
    })
}

/// A pool that connects on first use. For tests and pages that must render without a database.
pub fn connect_lazy(database_url: &str) -> Result<PgPool, String> {
    PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(3))
        .connect_lazy(database_url)
        .map_err(|error| {
            format!(
                "invalid database URL {}: {error}",
                redact_password(database_url)
            )
        })
}

/// Applies every pending migration. Safe to run again: applied ones are skipped.
pub async fn run_migrations(pool: &PgPool) -> Result<(), String> {
    MIGRATOR.run(pool).await.map_err(|error| {
        format!("database migration failed: {error}. Fix the migration file it names.")
    })
}

/// How many migrations this build contains.
pub fn known_migration_count() -> usize {
    MIGRATOR.iter().count()
}

/// How many migrations the database has applied successfully.
pub async fn applied_migration_count(pool: &PgPool) -> Result<i64, String> {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(pool)
        .await
        .map_err(|error| format!("cannot read applied migrations: {error}"))
}

/// The URL with any password replaced by `***`, for error messages.
pub fn redact_password(database_url: &str) -> String {
    let Some((scheme, rest)) = database_url.split_once("://") else {
        return database_url.to_string();
    };
    let Some((credentials, host)) = rest.split_once('@') else {
        return database_url.to_string();
    };
    match credentials.split_once(':') {
        Some((user, _password)) => format!("{scheme}://{user}:***@{host}"),
        None => database_url.to_string(),
    }
}
