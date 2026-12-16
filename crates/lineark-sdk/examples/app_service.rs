//! A long-running service acting as a Linear OAuth app (actor=app): it polls the
//! app's mentions, pages each mentioned issue's history, replies once per mention and
//! marks it read. The SDK README's "Running in a long-running service" explains why.
//! Run: `cargo run -p lineark-sdk --features tracing --example app_service -- --help`

use chrono::{DateTime, TimeDelta, Utc};
use lineark_sdk::generated::enums::PaginationOrderBy;
use lineark_sdk::generated::inputs::{
    CommentCreateInput, DateComparator, NotificationFilter, NotificationUpdateInput,
    StringComparator,
};
use lineark_sdk::generated::types::{
    Comment, Issue, IssueHistory, IssueLabel, IssueNotification, Notification, User,
};
use lineark_sdk::{rate_limit::Budget, Client, ClientCredentials, Connection};
use lineark_sdk::{DateTimeOrDuration, FileTokenStore, GraphQLFields, LinearError};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tracing::{info, warn};
use uuid::{Builder, Uuid};

const HELP: &str = "app_service: reply to the mentions of a Linear OAuth app (actor=app)
Usage: app_service [--token-file PATH] [--interval-secs N] [--once] [--revoke-on-exit]
  --token-file PATH  keeps the app token across restarts (default ./app-token.json)
  --interval-secs N  seconds between polls (default 30)
  --once             run one round and exit
  --revoke-on-exit   revoke the token and clear the file at exit (permanent shutdown)

Environment: LINEAR_CLIENT_ID and LINEAR_CLIENT_SECRET, the app's OAuth credentials
(enable \"Client credentials\" in the app's settings in Linear).";

/// Namespace of the reply ids: any fixed UUID (a new one re-answers every mention).
const REPLY_NAMESPACE: Uuid = uuid::uuid!("6f1e2d3c-4b5a-4978-8a6b-5c4d3e2f1a0b");

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
struct Me {
    name: String,
}

/// A mention: the interface's own fields, and `IssueNotification`'s in a fragment.
#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(rename_all = "camelCase")]
struct Mention {
    id: String,
    read_at: Option<DateTime<Utc>>,
    #[graphql(on = IssueNotification, nested)]
    comment: Option<CommentRef>,
    #[graphql(on = IssueNotification, nested)]
    issue: Option<IssueRow>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase")]
struct CommentRef {
    id: String,
    parent_id: Option<String>, // the thread's root comment, when this one is a reply
}

/// The mentioned issue. `args(…)` on a nested list is checked at compile time and
/// sent as variables of whatever query selects it (here, inside the fragment).
#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    id: String,
    identifier: String,
    #[graphql(nested, args(first = 20, order_by = PaginationOrderBy::CreatedAt))]
    labels: Connection<LabelRow>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    name: String,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = IssueHistory)]
#[serde(rename_all = "camelCase")]
struct HistoryRow {
    created_at: DateTime<Utc>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut token_file, mut interval_secs) = ("./app-token.json".to_string(), 30u64);
    let (mut once, mut revoke_on_exit) = (false, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--token-file" => token_file = args.next().ok_or("--token-file needs a path")?,
            "--interval-secs" => interval_secs = args.next().ok_or("needs N")?.parse()?,
            "--once" => once = true,
            "--revoke-on-exit" => revoke_on_exit = true,
            other => return Err(format!("unknown argument {other:?}; see --help").into()),
        }
    }
    let interval = Duration::from_secs(interval_secs);

    // Each GraphQL operation's span (name, attempts, complexity, budgets) on stderr.
    use tracing_subscriber::{filter::Targets, fmt, fmt::format::FmtSpan, prelude::*};
    let targets: Targets = "lineark_sdk=debug,app_service=info".parse()?;
    let layer = fmt::layer().with_writer(std::io::stderr);
    let layer = layer.with_span_events(FmtSpan::CLOSE).with_filter(targets);
    tracing_subscriber::registry().with(layer).init();

    // The widest scope set first, a narrower one if refused; the store keeps the token.
    let id = std::env::var("LINEAR_CLIENT_ID").map_err(|_| "LINEAR_CLIENT_ID is not set")?;
    let secret = std::env::var("LINEAR_CLIENT_SECRET").map_err(|_| "LINEAR_CLIENT_SECRET unset")?;
    let auth = Arc::new(
        ClientCredentials::new(id, secret, ["read", "write", "app:mentionable"])
            .or_scopes(["read", "write"])
            .with_store(Arc::new(FileTokenStore::new(&token_file))),
    );
    let client = Client::from_token_provider(auth.clone())?.with_max_retries(3);

    // A wrong secret or a disabled grant fails here, not at the first mention.
    let me = client.whoami::<Me>().await?;
    info!(app_user = %me.name, scopes = ?auth.granted_scopes(), "authenticated");

    // Ctrl-C: the round in progress finishes, then the loop exits.
    let mut ctrl_c = tokio::spawn(tokio::signal::ctrl_c());
    // At start, look back one interval: a mention seen twice is harmless (`reply_id`).
    let mut since = Utc::now() - TimeDelta::from_std(interval)?;
    loop {
        let started = Utc::now();
        let mut wait = interval;
        match round(&client, since).await {
            Ok(()) => since = started, // windows overlap a little, never leave a gap
            // Retries wait out short limits; a longer one comes back here.
            Err(e) if e.is_rate_limited() => wait = until(e.retry_at()).unwrap_or(wait),
            Err(e) => warn!(error = %e, "round failed; its window is read again next round"),
        }
        if let Some(rl) = client.last_rate_limit() {
            let left = |b: Option<Budget>| b.map(|b| (b.remaining, b.limit));
            info!(requests = ?left(rl.requests), complexity = ?left(rl.complexity), "rate limit (left, limit)");
            // Under 5% of a budget left: pause until it resets.
            for b in [rl.requests, rl.complexity].into_iter().flatten() {
                if b.remaining * 20 < b.limit {
                    wait = wait.max(until(b.reset_at).unwrap_or_default());
                }
            }
        }
        if once || ctrl_c.is_finished() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = &mut ctrl_c => break,
        }
    }

    // The token stays stored for the next start; a permanent shutdown revokes it
    // (`revoke()` also clears the store).
    if revoke_on_exit {
        auth.revoke().await?;
    }
    Ok(())
}

/// How long until `at`, if it's in the future.
fn until(at: Option<DateTime<Utc>>) -> Option<Duration> {
    at.and_then(|at| (at - Utc::now()).to_std().ok())
}

/// One poll: the app's mentions created since `since`.
async fn round(client: &Client, since: DateTime<Utc>) -> Result<(), LinearError> {
    let filter = NotificationFilter {
        r#type: StringComparator {
            eq: "issueCommentMention".to_string().into(),
            ..Default::default()
        }
        .into(),
        created_at: DateComparator {
            gte: DateTimeOrDuration::from(since).into(),
            ..Default::default()
        }
        .into(),
        ..Default::default()
    };
    let poll = client.with_operation_name("PollMentions"); // a stable name in logs and traces
    let query = poll.notifications::<Mention>().filter(filter);
    let mentions = query.first(50).all(500).await?;
    if mentions.truncated {
        warn!("over 500 new mentions; the rest come next round");
    }
    let mut result = Ok(());
    // A mention already marked read was handled by an earlier round.
    for m in mentions.nodes.iter().filter(|m| m.read_at.is_none()) {
        if let Err(e) = handle(client, m).await {
            warn!(notification = %m.id, error = %e, "mention not handled");
            result = Err(e); // go on with the others; this window is read again
        }
    }
    result
}

async fn handle(client: &Client, m: &Mention) -> Result<(), LinearError> {
    let (Some(comment), Some(issue)) = (&m.comment, &m.issue) else {
        return Ok(());
    };
    // The issue's whole history, 100 entries per request, at most 2,000.
    let query = client.history_of_issue::<HistoryRow>(&issue.id).first(100);
    let history = query.all(2_000).await?;
    let last = history.nodes.iter().map(|h| h.created_at).max();
    let labels: Vec<_> = issue.labels.nodes.iter().map(|l| &l.name).collect();
    let (key, entries) = (&issue.identifier, history.nodes.len());
    info!(issue = %key, ?labels, entries, ?last, "mentioned");
    // In the mention's thread: its root comment (the mention itself, if a root).
    let thread = comment.parent_id.as_ref().unwrap_or(&comment.id);
    let id = reply_id(&m.id);
    let reply = CommentCreateInput {
        id: id.to_string().into(),
        body: format!("Seen: {key} has {entries} history entries, labels {labels:?}.").into(),
        issue_id: issue.id.clone().into(),
        parent_id: thread.clone().into(),
        ..Default::default()
    };
    // An `is_conflict()` error: a comment with this id exists, posted by an earlier try.
    match client.comment_create::<CommentRef>(reply).await {
        Ok(_) => info!(notification = %m.id, reply = %id, "replied"),
        Err(e) if e.is_conflict() => info!(notification = %m.id, reply = %id, "already replied"),
        Err(e) => return Err(e),
    }
    // `notifications` lists single notifications (not inbox groups), so this marks one
    // read: `notificationUpdate(id, { readAt })`, not the group's `inboxNotificationUpdate`.
    let read = NotificationUpdateInput {
        read_at: Utc::now().into(),
        ..Default::default()
    };
    let update = client.notification_update::<Mention>(read, m.id.clone());
    update.await.map(drop)
}

/// The reply's id, derived from the notification's. Mutations aren't retried after a
/// timeout or 5xx (the write may have happened); a second attempt (next round, or after
/// a restart) sends the same id, Linear refuses it, and nothing is posted twice. It's a
/// name-based (v5) UUID stamped as version 4, since Linear documents ids "in UUID v4 format".
fn reply_id(notification_id: &str) -> Uuid {
    let v5 = Uuid::new_v5(&REPLY_NAMESPACE, notification_id.as_bytes());
    Builder::from_random_bytes(v5.into_bytes()).into_uuid()
}
