//! A private, throwaway PostgreSQL cluster for one test or one script run (decided 2026-12-09).
//!
//! `ThrowawayPostgres::start()` runs the installed PostgreSQL's `initdb` into a new folder under the
//! system temp folder (`retreat-site-postgres/`), starts it on a free 127.0.0.1 port with trust
//! authentication (no password exists), and creates the database `retreat_site`. Dropping the value
//! stops the server and deletes the folder, also when a test panics. Folders left by a killed process
//! are stopped and deleted by the next start once they are an hour old.
//!
//! Why not the PC's PostgreSQL service: it needs its superuser password and shares state between runs;
//! a private cluster needs only the binaries and leaves nothing behind. Finding the binaries:
//! `RETREAT_PG_BIN` (the folder holding `initdb`), else `initdb` on PATH, else the newest
//! `C:\Program Files\PostgreSQL\<version>\bin` or `/usr/lib/postgresql/<version>/bin` (GitHub's
//! Ubuntu runners have the latter).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The database created in every throwaway cluster.
pub const THROWAWAY_DATABASE_NAME: &str = "retreat_site";
/// The superuser `initdb` creates (trust authentication, no password).
pub const THROWAWAY_SUPERUSER: &str = "postgres";
/// Leftover cluster folders older than this are removed at the next start.
const LEFTOVER_AGE: Duration = Duration::from_secs(60 * 60);

static NEXT_CLUSTER_NUMBER: AtomicU64 = AtomicU64::new(0);

/// A running private cluster. Stops and deletes itself on drop.
pub struct ThrowawayPostgres {
    bin_dir: PathBuf,
    data_dir: PathBuf,
    cluster_dir: PathBuf,
    port: u16,
}

impl ThrowawayPostgres {
    /// Creates and starts a cluster with an empty `retreat_site` database. Blocking; takes a few seconds.
    pub fn start() -> Result<ThrowawayPostgres, String> {
        let bin_dir = find_postgres_bin_dir()?;
        let root = clusters_root();
        remove_leftover_clusters(&bin_dir, &root);
        let cluster_dir = root.join(format!(
            "{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            NEXT_CLUSTER_NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        let data_dir = cluster_dir.join("data");
        std::fs::create_dir_all(&cluster_dir)
            .map_err(|error| format!("cannot create {}: {error}", cluster_dir.display()))?;
        // From here on, `Drop` cleans up whatever was made.
        let mut cluster = ThrowawayPostgres {
            bin_dir,
            data_dir,
            cluster_dir,
            port: 0,
        };
        cluster.initialize_and_start()?;
        Ok(cluster)
    }

    fn initialize_and_start(&mut self) -> Result<(), String> {
        run_tool(
            &self.bin_dir,
            "initdb",
            &[
                "-D",
                &path_text(&self.data_dir),
                "-U",
                THROWAWAY_SUPERUSER,
                "--auth=trust",
                "--encoding=UTF8",
                "--locale=C",
                "--no-sync",
            ],
        )?;
        // The port is free when picked but not held until the server binds it, so a test starting its own
        // cluster at the same moment can take it first (found 2026-12-10: "could not bind IPv4 address" in
        // the check queue). Such a start is tried again on a new port; any other failure ends at once.
        let mut attempt = 1;
        loop {
            self.port = free_local_port()?;
            // Settings go in the config file (not `pg_ctl -o`) so no shell quoting differs between systems.
            // A later `port` line overrides an earlier one, so a retry only appends.
            let settings = format!(
                "\n# Added by retreat_site::throwaway_postgres\nport = {}\nlisten_addresses = '127.0.0.1'\n\
                 unix_socket_directories = ''\nfsync = off\nsynchronous_commit = off\nfull_page_writes = off\n",
                self.port
            );
            let config_path = self.data_dir.join("postgresql.conf");
            let mut config = std::fs::read_to_string(&config_path)
                .map_err(|error| format!("cannot read {}: {error}", config_path.display()))?;
            config.push_str(&settings);
            std::fs::write(&config_path, config)
                .map_err(|error| format!("cannot write {}: {error}", config_path.display()))?;
            let log_path = self.cluster_dir.join(format!("server-{attempt}.log"));
            let started = run_tool(
                &self.bin_dir,
                "pg_ctl",
                &[
                    "-D",
                    &path_text(&self.data_dir),
                    "-l",
                    &path_text(&log_path),
                    "-w",
                    "-t",
                    "60",
                    "start",
                ],
            );
            let Err(error) = started else { break };
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            if attempt < PORT_ATTEMPTS && port_was_taken(&log) {
                attempt += 1;
                continue;
            }
            return Err(format!(
                "{error}\nserver log ({}, attempt {attempt} of {PORT_ATTEMPTS}):\n{log}",
                log_path.display()
            ));
        }
        run_tool(
            &self.bin_dir,
            "createdb",
            &[
                "-h",
                "127.0.0.1",
                "-p",
                &self.port.to_string(),
                "-U",
                THROWAWAY_SUPERUSER,
                THROWAWAY_DATABASE_NAME,
            ],
        )?;
        Ok(())
    }

    /// `postgres://postgres@127.0.0.1:<port>/retreat_site`.
    pub fn database_url(&self) -> String {
        format!(
            "postgres://{THROWAWAY_SUPERUSER}@127.0.0.1:{}/{THROWAWAY_DATABASE_NAME}",
            self.port
        )
    }

    /// The folder that holds the cluster (deleted on drop).
    pub fn cluster_dir(&self) -> &Path {
        &self.cluster_dir
    }
}

impl Drop for ThrowawayPostgres {
    fn drop(&mut self) {
        stop_and_delete_cluster(&self.bin_dir, &self.cluster_dir);
    }
}

/// The folder holding every throwaway cluster of this PC.
pub fn clusters_root() -> PathBuf {
    std::env::temp_dir().join("retreat-site-postgres")
}

/// Finds the folder with `initdb`, `pg_ctl` and `createdb` (see the module comment for the order).
pub fn find_postgres_bin_dir() -> Result<PathBuf, String> {
    let initdb = executable_name("initdb");
    if let Ok(dir) = std::env::var("RETREAT_PG_BIN") {
        let dir = PathBuf::from(dir);
        if dir.join(&initdb).is_file() {
            return Ok(dir);
        }
        return Err(format!(
            "RETREAT_PG_BIN is {} but it holds no {initdb}",
            dir.display()
        ));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join(&initdb).is_file() {
                return Ok(dir);
            }
        }
    }
    for root in ["C:/Program Files/PostgreSQL", "/usr/lib/postgresql"] {
        if let Some(dir) = newest_version_bin_dir(Path::new(root), &initdb) {
            return Ok(dir);
        }
    }
    Err("PostgreSQL's initdb was not found. Install PostgreSQL (its server binaries), or set RETREAT_PG_BIN \
         to the folder that holds initdb, pg_ctl and createdb."
        .to_string())
}

/// `<root>/<version>/bin` with the highest numeric version that holds `initdb`.
fn newest_version_bin_dir(root: &Path, initdb: &str) -> Option<PathBuf> {
    let mut found: Vec<(u32, PathBuf)> = std::fs::read_dir(root)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let version: u32 = entry
                .file_name()
                .to_str()?
                .split('.')
                .next()?
                .parse()
                .ok()?;
            let bin = entry.path().join("bin");
            bin.join(initdb).is_file().then_some((version, bin))
        })
        .collect();
    found.sort_by_key(|(version, _)| *version);
    found.pop().map(|(_, bin)| bin)
}

fn executable_name(tool: &str) -> String {
    if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Runs a PostgreSQL tool and fails with its output. Output goes to files, not pipes: `pg_ctl start`
/// leaves the server running with the tool's handles, and a pipe would then never close.
fn run_tool(bin_dir: &Path, tool: &str, arguments: &[&str]) -> Result<(), String> {
    let program = bin_dir.join(executable_name(tool));
    let output_path = std::env::temp_dir().join(format!(
        "retreat-site-{tool}-{}-{}.log",
        std::process::id(),
        NEXT_CLUSTER_NUMBER.fetch_add(1, Ordering::Relaxed)
    ));
    let output_file = std::fs::File::create(&output_path)
        .map_err(|error| format!("cannot create {}: {error}", output_path.display()))?;
    let error_file = output_file
        .try_clone()
        .map_err(|error| format!("cannot open a log handle: {error}"))?;
    let status = Command::new(&program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(output_file)
        .stderr(error_file)
        .status()
        .map_err(|error| format!("cannot run {}: {error}", program.display()))?;
    let output = std::fs::read_to_string(&output_path).unwrap_or_default();
    let _ = std::fs::remove_file(&output_path);
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{tool} {} failed ({status}):\n{output}",
            arguments.join(" ")
        ))
    }
}

/// Starts tried on a new port when another process took the picked one first.
const PORT_ATTEMPTS: u32 = 5;

/// Whether a failed start's server log says the port was taken (PostgreSQL's own words, any platform).
fn port_was_taken(server_log: &str) -> bool {
    server_log.contains("could not bind")
        || server_log.contains("could not create any TCP/IP sockets")
}

/// A port nothing listens on right now (the OS picks it).
fn free_local_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|error| format!("cannot find a free local port: {error}"))?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|error| format!("cannot read the port: {error}"))
}

fn stop_and_delete_cluster(bin_dir: &Path, cluster_dir: &Path) {
    let data_dir = cluster_dir.join("data");
    if data_dir.join("postmaster.pid").exists() {
        let _ = run_tool(
            bin_dir,
            "pg_ctl",
            &["-D", &path_text(&data_dir), "-m", "immediate", "-w", "stop"],
        );
    }
    // Windows may hold files for a moment after the server exits.
    for _ in 0..20 {
        if std::fs::remove_dir_all(cluster_dir).is_ok() || !cluster_dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    eprintln!(
        "throwaway_postgres: could not delete {}; delete it by hand",
        cluster_dir.display()
    );
}

/// Stops and deletes clusters a killed process left behind (older than `LEFTOVER_AGE`).
fn remove_leftover_clusters(bin_dir: &Path, root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let old_enough = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > LEFTOVER_AGE);
        if old_enough {
            stop_and_delete_cluster(bin_dir, &entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::port_was_taken;

    #[test]
    fn a_start_that_lost_its_port_is_told_apart_from_other_failures() {
        let windows = "LOG:  could not bind IPv4 address \"127.0.0.1\": Only one usage of each socket address\n\
                       FATAL:  could not create any TCP/IP sockets";
        let linux = "LOG:  could not bind IPv4 address \"127.0.0.1\": Address already in use";
        assert!(port_was_taken(windows));
        assert!(port_was_taken(linux));
        assert!(!port_was_taken(
            "FATAL:  data directory \"x\" has invalid permissions"
        ));
        assert!(!port_was_taken(""));
    }
}
