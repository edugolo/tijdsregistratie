//! Operator CLI: bootstrap the first admin, import and export the organisation file, purge coordinates and clock notes, rotate
//! the data key, generate keys.
//!
//! Errors never include key material or personal data.

mod bootstrap;
mod rotate;
mod setup_code;
mod sites;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use crypto::{BlindIndexKey, DataKeys};
use orgconfig::Section;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::repo::org_config::{self, Options, Report};
use store::repo::{location_purge, person, setup};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "admin",
    version,
    about = "Operator CLI for the time registration app",
    after_help = "Environment: DATABASE_URL, DATA_KEY_FILE, BLIND_INDEX_KEY_FILE, APP_ORIGIN (bootstrap-admin only)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print a new key line `vN:<base64>` (redirect to a file with mode 0600)
    GenerateKey {
        /// Key version, 1..=255
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..))]
        version: u8,
    },
    /// Print a new Web Push (VAPID) key line `vapid:<base64url>` (redirect to a file with mode
    /// 0600); the public key goes to stderr
    GenerateVapidKey,
    /// Create the first admin and print an enrollment link and QR code
    BootstrapAdmin {
        /// Display name of the admin
        #[arg(long)]
        name: String,
        /// Create another admin even if an active one exists
        #[arg(long)]
        force: bool,
    },
    /// Create or update sites from a sites file (the first time matched by exact name; later by
    /// the key made from the name). Use `import-config` for the full organisation file
    SeedSites {
        #[arg(long)]
        file: PathBuf,
    },
    /// Import an organisation file (sites, steering groups, contract types, time kinds,
    /// activities): idempotent, never deletes, sections that are absent stay as they are
    ImportConfig {
        #[arg(long)]
        file: PathBuf,
        /// Report what would change and write nothing
        #[arg(long)]
        dry_run: bool,
        /// Deactivate entries of the described sections that the file does not list
        #[arg(long)]
        deactivate_missing: bool,
    },
    /// Print the current state as an organisation file (to stdout)
    ExportConfig {
        /// Only these sections, comma separated: site_group, site, steering_group, contract_type,
        /// time_kind, activity (default: all)
        #[arg(long, value_delimiter = ',')]
        section: Vec<Section>,
    },
    /// Purge stored coordinates, clock notes and message texts older than their retention period
    PurgeLocations {
        /// Cutoff on the event time (RFC 3339) for coordinates and clock notes; default: now minus the
        /// configured location retention days. Message texts always use their own retention period
        #[arg(long)]
        before: Option<DateTime<Utc>>,
    },
    /// Re-encrypt personal data with the newest key in the key file
    RotateKey,
    /// List admins (ids and names)
    ListAdmins,
    /// Print a fresh setup code for the first-run wizard (invalidates older codes)
    SetupCode,
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("environment variable {name} is not set"))
}

async fn connect() -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&env("DATABASE_URL")?)
        .await
        .context("cannot connect to the database")?;
    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .context("cannot run migrations")?;
    Ok(pool)
}

fn read(file: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))
}

/// Applies `config` in one transaction (nothing is written with `dry_run`).
async fn import(config: &orgconfig::OrgConfig, options: Options) -> Result<Report> {
    let keys = data_keys()?;
    let pool = connect().await?;
    let mut conn = pool.acquire().await?;
    Ok(org_config::apply(&mut conn, &keys, config, None, options).await?)
}

fn print_report(report: &Report, dry_run: bool) {
    if dry_run {
        println!("Dry run: nothing was written.");
    }
    println!(
        "{} created, {} updated, {} unchanged, {} deactivated",
        report.created.len(),
        report.updated.len(),
        report.unchanged.len(),
        report.deactivated.len()
    );
    for (label, items) in [
        ("created", &report.created),
        ("updated", &report.updated),
        ("deactivated", &report.deactivated),
        ("in the database but not in the file", &report.not_in_file),
    ] {
        for i in items {
            println!("  {label}: {} {}", i.section, i.id);
        }
    }
}

/// A warning line when the key file at `path` is accessible by group or others.
#[cfg(unix)]
fn permission_warning(name: &str, path: &std::path::Path) -> Option<String> {
    crypto::check_permissions(path)
        .err()
        .map(|w| format!("warning: {name}: {w}"))
}

#[cfg(not(unix))]
fn permission_warning(_name: &str, _path: &std::path::Path) -> Option<String> {
    None
}

/// Reads a key file path from the environment, warning on stderr when it is not private.
fn key_path(name: &str) -> Result<PathBuf> {
    let path = PathBuf::from(env(name)?);
    if let Some(w) = permission_warning(name, &path) {
        eprintln!("{w}");
    }
    Ok(path)
}

fn data_keys() -> Result<DataKeys> {
    DataKeys::from_file(key_path("DATA_KEY_FILE")?).context("cannot load DATA_KEY_FILE")
}

fn blind_key() -> Result<BlindIndexKey> {
    BlindIndexKey::from_file(key_path("BLIND_INDEX_KEY_FILE")?)
        .context("cannot load BLIND_INDEX_KEY_FILE")
}

#[tokio::main]
async fn main() {
    if let Err(e) = run(Cli::parse().command).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(command: Command) -> Result<()> {
    match command {
        Command::GenerateKey { version } => {
            println!("{}", crypto::generate_key_line(version));
        }
        Command::GenerateVapidKey => {
            let key = push::VapidKey::generate();
            println!("{}", key.to_line());
            // Not secret, and not part of the file: the server derives it from the private key.
            eprintln!("Public key: {}", key.public_key());
        }
        Command::BootstrapAdmin { name, force } => {
            let name = name.trim();
            if name.is_empty() {
                bail!("--name must not be empty");
            }
            let origin = env("APP_ORIGIN")?;
            let (keys, blind) = (data_keys()?, blind_key()?);
            let pool = connect().await?;
            let (id, url) =
                bootstrap::bootstrap(&pool, &keys, &blind, &origin, name, force).await?;
            println!("Admin created: {id}");
            println!("Enrollment link (valid 30 minutes, single use):\n{url}\n");
            println!("{}", bootstrap::render_qr(&url)?);
        }
        Command::SeedSites { file } => {
            let config = sites::parse_sites(&read(&file)?)?;
            let report = import(&config, Options::default()).await?;
            print_report(&report, false);
        }
        Command::ImportConfig {
            file,
            dry_run,
            deactivate_missing,
        } => {
            let config = orgconfig::parse(&read(&file)?).map_err(|problems| {
                let lines: Vec<String> = problems.iter().map(ToString::to_string).collect();
                anyhow::anyhow!("invalid organisation file:\n{}", lines.join("\n"))
            })?;
            let options = Options {
                dry_run,
                deactivate_missing,
            };
            print_report(&import(&config, options).await?, dry_run);
        }
        Command::ExportConfig { section } => {
            let sections = if section.is_empty() {
                Section::ALL.to_vec()
            } else {
                section
            };
            let keys = data_keys()?;
            let pool = connect().await?;
            let config = org_config::snapshot(&pool, &keys, &sections).await?;
            print!("{}", orgconfig::to_toml(&config)?);
        }
        Command::PurgeLocations { before } => {
            let pool = connect().await?;
            let Some(run) = location_purge::run_location_purge(&pool, Utc::now(), before).await?
            else {
                bail!("another instance is running the purge; try again later");
            };
            println!(
                "Purged {} locations and {} clock notes older than {}, and {} messages older than {}",
                run.locations,
                run.notes,
                run.cutoff.to_rfc3339(),
                run.messages,
                run.message_cutoff.to_rfc3339()
            );
        }
        Command::RotateKey => {
            let keys = data_keys()?;
            let pool = connect().await?;
            let r = rotate::rotate(&pool, &keys, 200).await?;
            println!("Re-encrypted to key version {}:", keys.current_version());
            println!("  person display names: {}", r.person_display_name);
            println!("  person e-mail addresses: {}", r.person_email);
            println!("  site addresses: {}", r.site_address);
            println!("  push subscriptions: {}", r.push_subscription);
            println!("  e-mail server credentials: {}", r.smtp_secrets);
            println!(
                "Not rotated (append-only): time_event locations, clock notes, correction \
                 reasons, export supersession reasons and message bodies. Keep older key versions in the key file until \
                 every location, clock note and message written with them has been purged, \
                 and as long as the correction and supersession reasons written with them are needed."
            );
        }
        Command::SetupCode => {
            let pool = connect().await?;
            println!("Setup code: {}", setup_code::issue(&pool).await?);
            println!("Valid for {} hours, single use.", setup::CODE_TTL_HOURS);
        }
        Command::ListAdmins => {
            let keys = data_keys()?;
            let pool = connect().await?;
            let ids: Vec<Uuid> = sqlx::query_scalar(
                "SELECT DISTINCT person_id FROM role_assignment WHERE role = 'admin'",
            )
            .fetch_all(&pool)
            .await?;
            let mut admins = Vec::new();
            for id in ids {
                if let Some(p) = person::get_person(&pool, &keys, id).await? {
                    admins.push(p);
                }
            }
            admins.sort_by_key(|p| p.created_at);
            for p in admins {
                let state = if p.active { "active" } else { "inactive" };
                println!("{}\t{}\t{}", p.id, state, p.display_name);
            }
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn world_readable_key_file_is_warned_about_without_leaking_content() {
        let path = std::env::temp_dir().join(format!("admin-key-{}", Uuid::new_v4()));
        std::fs::write(&path, "v1:secret-material").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let w = permission_warning("DATA_KEY_FILE", &path).expect("warning");
        assert!(w.contains("DATA_KEY_FILE") && w.contains("644") && !w.contains("secret"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(permission_warning("DATA_KEY_FILE", &path), None);
        std::fs::remove_file(&path).unwrap();
    }
}
