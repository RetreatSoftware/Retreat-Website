//! `retreat_site`: the website binary.
//!
//!   retreat_site serve                      serve the site (RETREAT_DATABASE_URL required,
//!                                           RETREAT_BIND default 127.0.0.1:8080); runs pending migrations
//!   retreat_site run-script <file.cmds> [--snapshot-dir <dir>]
//!                                           run a script against a throwaway PostgreSQL and a live local
//!                                           server; PNGs go to <dir> (default target/snapshots)
//!   retreat_site owner <command line>       run an owner command (`site.owner.*`: register games, create or
//!                                           revoke server keys, check the ledger) against RETREAT_DATABASE_URL; prints the
//!                                           JSON answer (a new server key is shown only there, once)
//!   retreat_site commands                   list every registered command
//!
//! Exit code 0 on success, 1 on failure (the message says what failed and what to do), 2 on bad usage.

use std::path::{Path, PathBuf};

use retreat_site::app::{AppState, router};
use retreat_site::commands::{SITE_COMMANDS, usage_of};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::script_runner::{SnapshotTarget, load_script, run_script};
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use retreat_site::wallet::spawn_periodic_ledger_check;

const USAGE: &str = "usage: retreat_site serve | retreat_site run-script <file.cmds> [--snapshot-dir <dir>] | retreat_site owner <command line> | retreat_site commands";
const DEFAULT_BIND: &str = "127.0.0.1:8080";

#[tokio::main]
async fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.first().map(String::as_str) {
        Some("serve") if arguments.len() == 1 => serve().await,
        Some("run-script") => match parse_run_script_arguments(&arguments[1..]) {
            Ok((script, folder)) => run_script_command(&script, folder).await,
            Err(error) => usage_error(&error),
        },
        Some("owner") if arguments.len() > 1 => owner_command(&arguments[1..].join(" ")).await,
        Some("commands") if arguments.len() == 1 => {
            for command in SITE_COMMANDS {
                println!("{:<34} {}", usage_of(command), command.summary);
            }
            Ok(())
        }
        _ => usage_error("unknown or missing subcommand"),
    };
    if let Err(error) = result {
        eprintln!("retreat_site: {error}");
        std::process::exit(1);
    }
}

fn usage_error(problem: &str) -> Result<(), String> {
    eprintln!("retreat_site: {problem}\n{USAGE}");
    std::process::exit(2);
}

fn parse_run_script_arguments(arguments: &[String]) -> Result<(PathBuf, Option<PathBuf>), String> {
    match arguments {
        [script] => Ok((PathBuf::from(script), None)),
        [script, flag, folder] if flag == "--snapshot-dir" => {
            Ok((PathBuf::from(script), Some(PathBuf::from(folder))))
        }
        _ => Err("run-script takes <file.cmds> and optionally --snapshot-dir <dir>".to_string()),
    }
}

async fn database_url_from_env() -> Result<String, String> {
    std::env::var("RETREAT_DATABASE_URL").map_err(|_| {
        "RETREAT_DATABASE_URL is not set; set it to postgres://user:password@host:port/database"
            .to_string()
    })
}

async fn owner_command(line: &str) -> Result<(), String> {
    let config = SiteConfig::compiled()?;
    let pool = connect(&database_url_from_env().await?).await?;
    run_migrations(&pool).await?;
    let state = AppState::new(config, pool);
    let outcome = execute_owner_command(&state, line)
        .await
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).map_err(|error| error.to_string())?
    );
    Ok(())
}

async fn serve() -> Result<(), String> {
    let config = SiteConfig::compiled()?;
    let database_url = database_url_from_env().await?;
    let bind = std::env::var("RETREAT_BIND").unwrap_or_else(|_| DEFAULT_BIND.to_string());
    let pool = connect(&database_url).await?;
    run_migrations(&pool).await?;
    // The periodic ledger integrity check (WEBSITE_SPEC.md section 9); stops with the process.
    let _ledger_check = spawn_periodic_ledger_check(pool.clone());
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .map_err(|error| {
            format!("cannot listen on {bind}: {error}; set RETREAT_BIND to a free address")
        })?;
    println!(
        "retreat_site: serving {} on http://{bind}",
        config.platform_name
    );
    axum::serve(
        listener,
        router(AppState::new(config, pool))
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|error| format!("server stopped: {error}"))
}

async fn run_script_command(script: &Path, folder: Option<PathBuf>) -> Result<(), String> {
    let lines = load_script(script)?;
    let folder = folder.unwrap_or_else(|| PathBuf::from("target").join("snapshots"));
    let config = SiteConfig::compiled()?;
    // Blocking start (a few seconds); dropped at the end of this function: server stopped, folder deleted.
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .map_err(|error| format!("throwaway PostgreSQL task failed: {error}"))??;
    let pool = connect(&postgres.database_url()).await?;
    run_migrations(&pool).await?;
    let state = AppState::new(config, pool.clone());
    let site = router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|error| format!("cannot open a local port for the script's server: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("cannot read the server address: {error}"))?;
    let server = tokio::spawn(
        axum::serve(
            listener,
            site.clone()
                .into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .into_future(),
    );
    let target = SnapshotTarget {
        base_url: format!("http://{address}"),
        folder,
    };
    println!(
        "run-script: {} ({} lines) against {}",
        script.display(),
        lines.len(),
        target.base_url
    );
    let result = run_script(&state, &lines, Some(&target)).await;
    server.abort();
    pool.close().await;
    drop(postgres);
    let written = result.map_err(|error| format!("{}: {error}", script.display()))?;
    for path in &written {
        println!(
            "run-script: wrote {} (open it and look at it)",
            path.display()
        );
    }
    println!("run-script: {} passed", script.display());
    Ok(())
}
