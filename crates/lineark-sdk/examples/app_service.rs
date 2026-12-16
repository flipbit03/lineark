//! A Linear OAuth app (actor=app) service: replies once to each mention of the app, then
//! marks it read. The SDK README's "Running in a long-running service" explains it.

use chrono::{DateTime, TimeDelta, Utc};
use lineark_sdk::generated::{enums::PaginationOrderBy, inputs::*, types::*};
use lineark_sdk::{strict, LinearError};
use lineark_sdk::{Client, ClientCredentials, Connection, FileTokenStore, GraphQLFields};
use serde::Deserialize;
use std::{collections::HashMap, num::NonZeroU64, sync::Arc, time::Duration};
use tracing::{info, warn};
use uuid::{Builder, Uuid};

const HELP: &str = "app_service: reply to the mentions of a Linear OAuth app (actor=app)
Usage: app_service [--token-file PATH] [--interval-secs N] [--once] [--revoke-on-exit]
  --token-file PATH  keeps the app token across restarts (default ./app-token.json)
  --interval-secs N  seconds between polls (default 30)
  --once             run one round and exit (non-zero if a mention failed)
  --revoke-on-exit   revoke the token and clear the file at exit (permanent shutdown)
It answers unread mentions up to 24 h old; Ctrl-C or SIGTERM ends it after the round.
Environment: LINEAR_CLIENT_ID and LINEAR_CLIENT_SECRET (the app's OAuth credentials).";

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
#[graphql(full_type = Notification)]
struct NotificationRef {
    id: String,
}
#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase")]
struct CommentRef {
    id: String,
    parent_id: Option<String>, // the thread's root comment, when this one is a reply
}

/// The mentioned issue; `args(…)` is checked at compile time, and sent as variables.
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

type Pending = HashMap<String, (Mention, u32)>;
type Res = Result<(), LinearError>;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut file, mut secs, mut once, mut revoke) = ("./app-token.json".into(), 30, false, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--token-file" => file = value()?,
            "--interval-secs" => secs = value()?.parse::<NonZeroU64>()?.get(),
            "--once" => once = true,
            "--revoke-on-exit" => revoke = true,
            other => return Err(format!("unknown argument {other:?}; see --help").into()),
        }
    }
    let interval = Duration::from_secs(secs);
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
            .with_store(Arc::new(FileTokenStore::new(&file))),
    );
    let client = Client::from_token_provider(auth.clone())?.with_max_retries(3);
    // A wrong secret or a disabled grant fails here, not at the first mention.
    let me = client.whoami::<Me>().await?;
    let scopes = auth.granted_scopes().unwrap_or_default();
    info!(app_user = %me.name, ?scopes, "authenticated");
    if !scopes.iter().any(|s| s == "app:mentionable") {
        warn!("no app:mentionable scope: people can't mention the app");
    }
    let mut stop = tokio::spawn(shutdown_signal());
    let until = |at: Option<DateTime<Utc>>| at.and_then(|at| (at - Utc::now()).to_std().ok());
    // Windows overlap by `margin` (clock skew, lag); `read_at` and `reply_id` dedupe.
    let margin = TimeDelta::from_std(interval)?.max(TimeDelta::minutes(2));
    let (mut since, mut pending) = (Utc::now() - TimeDelta::hours(24), Pending::new());
    loop {
        let (started, mut wait) = (Utc::now(), interval);
        let result = round(&client, since - margin, &mut pending).await;
        if let Err(e) = &result {
            warn!(error = %e, "round stopped; its window is read again next round");
            wait = until(e.retry_at()).unwrap_or(wait).max(interval); // a long rate limit
        } else {
            since = started;
        }
        if let Some(rl) = client.last_rate_limit() {
            info!(?rl, "rate limit");
            // Under 5% of a budget left: pause until it resets.
            for b in [rl.requests, rl.complexity, rl.endpoint.map(|e| e.budget)] {
                if let Some(b) = b.filter(|b| b.remaining < b.limit / 20) {
                    wait = wait.max(until(b.reset_at).unwrap_or_default());
                }
            }
        }
        if once && (result.is_err() || !pending.is_empty()) {
            return Err("the round failed (see the log)".into());
        }
        if once || stop.is_finished() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = &mut stop => break,
        }
    }

    // The token stays stored for the next start; a permanent shutdown revokes it.
    if revoke {
        auth.revoke().await?;
    }
    Ok(())
}

/// Ctrl-C, or SIGTERM (what service managers send) on Unix.
async fn shutdown_signal() {
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("a SIGTERM handler");
    #[cfg(unix)]
    tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// One poll: unread mentions since `from`, and earlier failures (kept for three attempts,
/// then left unread for a restart's look-back, so one bad mention can't block the rest).
async fn round(client: &Client, from: DateTime<Utc>, pending: &mut Pending) -> Res {
    let filter = serde_json::json!({ "type": { "eq": "issueCommentMention" },
                                     "createdAt": { "gte": from } });
    let filter: NotificationFilter = strict::from_value(filter).expect("a valid filter");
    let poll = client.with_operation_name("PollMentions"); // a stable name in logs and traces
    let query = poll.notifications::<Mention>().filter(filter).first(100);
    let mentions = query.all(usize::MAX).await?; // every page: nothing is left behind
    for m in mentions.nodes.into_iter().filter(|m| m.read_at.is_none()) {
        pending.entry(m.id.clone()).or_insert((m, 0));
    }
    for id in pending.keys().cloned().collect::<Vec<_>>() {
        let (m, attempts) = pending.get_mut(&id).expect("a listed key");
        match handle(client, m).await {
            Ok(()) => {}
            Err(e) if e.is_rate_limited() => return Err(e), // the rest waits for later
            Err(e) if *attempts < 2 => {
                *attempts += 1;
                warn!(notification = %id, error = %e, "mention failed; retried next round");
                continue;
            }
            Err(e) => warn!(notification = %id, error = %e, "mention failed 3 times; left unread"),
        }
        pending.remove(&id);
    }
    Ok(())
}

async fn handle(client: &Client, m: &Mention) -> Res {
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
    let id = reply_id(&m.id).to_string();
    // In the mention's thread: its root comment (the mention itself, if a root).
    let thread = comment.parent_id.clone().unwrap_or(comment.id.clone());
    let reply = CommentCreateInput {
        id: id.clone().into(),
        body: format!("Seen: {key} has {entries} history entries, labels {labels:?}.").into(),
        issue_id: issue.id.clone().into(),
        parent_id: thread.into(),
        ..Default::default()
    };
    // A conflict says a comment with this id exists (an earlier attempt), but Linear also
    // sends phantom ones: it counts as posted only if the comment is really there.
    match client.comment_create::<CommentRef>(reply).await {
        Ok(_) => info!(notification = %m.id, reply = %id, "replied"),
        Err(e) if e.is_conflict() && client.comment::<CommentRef>().id(&id).await.is_ok() => {
            info!(notification = %m.id, reply = %id, "already replied")
        }
        Err(e) => return Err(e),
    }
    // `notifications` lists single notifications (not inbox groups): mark this one read
    // with `notificationUpdate(id, { readAt })`, not the group's `inboxNotificationUpdate`.
    let read = NotificationUpdateInput {
        read_at: Utc::now().into(),
        ..Default::default()
    };
    let update = client.notification_update::<NotificationRef>(read, m.id.clone());
    info!(notification = %update.await?.id, "marked read");
    Ok(())
}

/// The reply's id, derived from the notification's, so a second attempt can't post twice:
/// a v5 UUID stamped as version 4, since Linear documents ids "in UUID v4 format".
fn reply_id(notification_id: &str) -> Uuid {
    let v5 = Uuid::new_v5(&REPLY_NAMESPACE, notification_id.as_bytes());
    Builder::from_random_bytes(v5.into_bytes()).into_uuid()
}
