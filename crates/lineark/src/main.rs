mod backup;
mod commands;
mod exit;
mod output;
pub mod profile;
mod version_check;

use clap::{Parser, Subcommand};
use lineark_sdk::Client;
use std::path::PathBuf;

/// lineark — Linear CLI for humans and LLMs
#[derive(Debug, Parser)]
#[command(
    name = "lineark",
    version,
    about,
    after_help = update_hint_blocking(),
    after_long_help = long_help_footer(&update_hint_blocking())
)]
struct Cli {
    /// API token (overrides $LINEAR_API_TOKEN and ~/.linear_api_token).
    #[arg(long, global = true, conflicts_with = "profile")]
    api_token: Option<String>,

    /// Use API token from ~/.linear_api_token_{name}.
    #[arg(long, global = true, conflicts_with = "api_token")]
    profile: Option<String>,

    /// Output format. Auto-detected if not specified (human for terminal, json for pipe).
    #[arg(long, global = true)]
    format: Option<output::Format>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show authenticated user info.
    Whoami,
    /// Manage teams.
    Teams(commands::teams::TeamsCmd),
    /// Manage users.
    Users(commands::users::UsersCmd),
    /// Manage projects.
    Projects(commands::projects::ProjectsCmd),
    /// Manage issue labels.
    Labels(commands::labels::LabelsCmd),
    /// Manage cycles.
    Cycles(commands::cycles::CyclesCmd),
    /// Manage issues.
    Issues(commands::issues::IssuesCmd),
    /// Manage comments.
    Comments(commands::comments::CommentsCmd),
    /// Manage issue relations (blocking, related, duplicate, similar).
    Relations(commands::relations::RelationsCmd),
    /// React to comments and issues with an emoji.
    Reactions(commands::reactions::ReactionsCmd),
    /// Manage documents.
    Documents(commands::documents::DocumentsCmd),
    /// Manage project milestones.
    ProjectMilestones(commands::milestones::MilestonesCmd),
    /// Manage file embeds (download/upload).
    Embeds(commands::embeds::EmbedsCmd),
    /// Your inbox: list notifications, mark them read, archive them.
    Notifications(commands::notifications::NotificationsCmd),
    /// Print a compact LLM-friendly command reference.
    Usage,
    /// Manage lineark itself (update, etc.).
    #[command(name = "self")]
    SelfCmd(commands::self_cmd::SelfCmd),
}

/// The environment variables, for `--help`.
const ENVIRONMENT_HELP: &str = "\
Environment:
  LINEAR_API_TOKEN       API token (after --api-token/--profile, before ~/.linear_api_token)
  LINEARK_MAX_RETRIES    retries for transient failures (default 3; 0 turns them off)
  LINEARK_TIMEOUT_SECS   time limit per request, in seconds (default 60)
  LINEARK_DEBUG=1        print each request (name, status, cost, retries) to stderr";

/// `LINEARK_DEBUG=1` (or `true`): print the SDK's request spans to stderr, one line
/// per finished request plus one per retry. Off otherwise (no subscriber at all).
fn init_debug() {
    let on = std::env::var("LINEARK_DEBUG")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true"))
        .unwrap_or(false);
    if !on {
        return;
    }
    use std::io::IsTerminal;
    use tracing_subscriber::fmt::format::FmtSpan;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    // `without_time` on the event format only: on the layer it would also drop the
    // span timing (`time.busy`/`time.idle`), i.e. each request's duration.
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_span_events(FmtSpan::CLOSE)
        .event_format(
            tracing_subscriber::fmt::format()
                .without_time()
                .with_target(false)
                .compact(),
        )
        .with_ansi(std::io::stderr().is_terminal());
    let filter = tracing_subscriber::filter::Targets::new().with_target(
        "lineark_sdk",
        tracing_subscriber::filter::LevelFilter::DEBUG,
    );
    tracing_subscriber::registry()
        .with(layer)
        .with(filter)
        .init();
}

/// The `--help` footer: the exit codes, the environment, then the update hint. clap shows
/// `after_long_help` instead of `after_help` for `--help`, so every section of the
/// long help's footer goes here, never in a second `after_*` attribute.
fn long_help_footer(update_hint: &str) -> String {
    let mut footer = exit::EXIT_CODES_HELP.to_string();
    footer.push_str("\n\n");
    footer.push_str(ENVIRONMENT_HELP);
    if !update_hint.is_empty() {
        footer.push_str("\n\n");
        footer.push_str(update_hint.trim_start_matches('\n'));
    }
    footer
}

/// Build an update hint for clap's `after_help` using only the local cache (no network, no async).
/// If the cache is stale or missing, no hint is shown — the online check happens in `usage`
/// and `self update` instead.
fn update_hint_blocking() -> String {
    if version_check::is_dev_build() {
        return String::new();
    }
    let latest = version_check::get_cached_version();
    format_update_hint(latest.as_deref())
}

/// Format the update hint string. Shared by --help and usage.
pub fn format_update_hint(latest: Option<&str>) -> String {
    let current = version_check::current_version();
    match latest {
        Some(v) if version_check::is_newer(current, v) => {
            format!("\nUpdate available: {current} → {v}\nRun `lineark self update` to upgrade.\n")
        }
        _ => String::new(),
    }
}

/// Resolve the home directory or exit with error.
fn home_dir() -> PathBuf {
    home::home_dir().unwrap_or_else(|| {
        eprintln!("Error: could not determine home directory");
        std::process::exit(1);
    })
}

#[tokio::main]
async fn main() {
    init_debug();
    let cli = Cli::parse();
    let format = output::resolve_format(cli.format);

    // Handle commands that don't need auth.
    match cli.command {
        Command::Usage => {
            commands::usage::run(cli.profile.as_deref()).await;
            return;
        }
        Command::SelfCmd(cmd) => {
            if let Err(e) = commands::self_cmd::run(cmd).await {
                fail(e);
            }
            return;
        }
        _ => {}
    }

    // Resolve client.
    let home = home_dir();
    let client = match (&cli.api_token, &cli.profile) {
        (Some(_), Some(_)) => unreachable!(), // clap conflicts_with prevents this
        (Some(token), None) => Client::from_token(token),
        (None, Some(name)) => {
            let path = profile::token_path(&home, name);
            Client::from_token_file(&path).map_err(|_| {
                lineark_sdk::LinearError::AuthConfig(profile::not_found_error(name, &home))
            })
        }
        (None, None) => Client::from_env()
            .or_else(|_| Client::from_token_file(&profile::token_path(&home, "default"))),
    };
    let client = client.map_err(anyhow::Error::from);
    #[cfg(feature = "test-hooks")]
    let client = client.and_then(apply_test_hooks);
    let client = match client.and_then(configure_client) {
        Ok(c) => c,
        Err(e) => fail(e),
    };

    let result = match cli.command {
        Command::Whoami => commands::viewer::run(&client, format).await,
        Command::Teams(cmd) => commands::teams::run(cmd, &client, format).await,
        Command::Users(cmd) => commands::users::run(cmd, &client, format).await,
        Command::Projects(cmd) => commands::projects::run(cmd, &client, format).await,
        Command::Labels(cmd) => commands::labels::run(cmd, &client, format).await,
        Command::Cycles(cmd) => commands::cycles::run(cmd, &client, format).await,
        Command::Issues(cmd) => commands::issues::run(cmd, &client, format).await,
        Command::Comments(cmd) => commands::comments::run(cmd, &client, format).await,
        Command::Relations(cmd) => commands::relations::run(cmd, &client, format).await,
        Command::Reactions(cmd) => commands::reactions::run(cmd, &client, format).await,
        Command::Documents(cmd) => commands::documents::run(cmd, &client, format).await,
        Command::Embeds(cmd) => commands::embeds::run(cmd, &client, format).await,
        Command::ProjectMilestones(cmd) => commands::milestones::run(cmd, &client, format).await,
        Command::Notifications(cmd) => commands::notifications::run(cmd, &client, format).await,
        Command::Usage | Command::SelfCmd(_) => unreachable!(),
    };

    if let Err(e) = result {
        fail(e);
    }
}

/// Test builds only (feature `test-hooks`, never in a release): point the client at a
/// mock Linear with `LINEARK_TEST_API_BASE` and `LINEARK_TEST_UPLOADS_ORIGIN`. The SDK's
/// loopback rule still applies, so plain http goes only to localhost.
#[cfg(feature = "test-hooks")]
fn apply_test_hooks(client: Client) -> anyhow::Result<Client> {
    use anyhow::Context;
    let var = |name| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let mut client = client;
    if let Some(base) = var("LINEARK_TEST_API_BASE") {
        client = client
            .with_api_base(&base)
            .context("LINEARK_TEST_API_BASE")?;
    }
    if let Some(origin) = var("LINEARK_TEST_UPLOADS_ORIGIN") {
        let endpoints = client
            .endpoints()
            .clone()
            .with_uploads_origin(&origin)
            .context("LINEARK_TEST_UPLOADS_ORIGIN")?;
        client = client.with_endpoints(endpoints);
    }
    Ok(client)
}

/// Print `e` (with its causes) and exit with its class's code (see `exit.rs`).
fn fail(e: anyhow::Error) -> ! {
    eprintln!("Error: {}", exit::render(&e));
    std::process::exit(exit::exit_code(&e));
}

/// Retries reads and connect failures (3 by default) and applies the request timeout.
/// `LINEARK_MAX_RETRIES` (0 turns retries off) and `LINEARK_TIMEOUT_SECS` override.
fn configure_client(client: Client) -> anyhow::Result<Client> {
    let retries = env_number("LINEARK_MAX_RETRIES")?.unwrap_or(DEFAULT_MAX_RETRIES);
    let mut client = client
        .with_user_agent(concat!("lineark/", env!("CARGO_PKG_VERSION")))?
        .with_max_retries(retries);
    if let Some(secs) = env_number("LINEARK_TIMEOUT_SECS")? {
        if secs == 0 {
            anyhow::bail!("LINEARK_TIMEOUT_SECS must be at least 1");
        }
        client = client.with_timeout(std::time::Duration::from_secs(secs.into()));
    }
    Ok(client)
}

const DEFAULT_MAX_RETRIES: u32 = 3;

fn env_number(name: &str) -> anyhow::Result<Option<u32>> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v
            .trim()
            .parse::<u32>()
            .map(Some)
            .map_err(|_| anyhow::anyhow!("{name} must be a whole number, got '{v}'")),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_help_footer_keeps_update_hint() {
        let footer = long_help_footer("\nUpdate available: 1.0 → 2.0\n");
        let exit = footer.find("Exit codes").expect("exit codes");
        let env = footer.find("Environment:").expect("environment");
        let hint = footer.find("Update available").expect("hint");
        assert!(exit < env && env < hint, "{footer}");
        assert!(footer.contains("LINEARK_DEBUG=1"), "{footer}");
        assert!(!long_help_footer("").ends_with('\n'));
    }
}
