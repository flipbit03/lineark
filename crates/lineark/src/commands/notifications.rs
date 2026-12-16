use clap::Args;
use lineark_sdk::generated::inputs::{InboxNotificationUpdateInput, NotificationEntityInput};
use lineark_sdk::generated::types::{
    ActorBot, Comment, ExternalUser, IssueNotification, Notification, ProjectNotification, User,
};
use lineark_sdk::{Client, GraphQLFields, MaybeUndefined};
use serde::{Deserialize, Serialize};
use tabled::Tabled;

use super::helpers::{split_ids, ProjectRef};
use super::issues::{actor_name, RelatedIssueRef};
use crate::exit;
use crate::output::{self, Format};

/// Your Linear inbox: list notifications, mark them read or unread, archive them.
#[derive(Debug, Args)]
pub struct NotificationsCmd {
    #[command(subcommand)]
    pub action: NotificationsAction,
}

#[derive(Debug, clap::Subcommand)]
pub enum NotificationsAction {
    /// List your inbox, newest first
    ///
    /// The inbox as Linear's app shows it: one notification per group of related
    /// activity, without archived or snoozed notifications. With an app's token
    /// (OAuth actor=app), it is the app's own inbox.
    ///
    /// Each row: id, kind (the notification's GraphQL type, e.g. IssueNotification),
    /// type (Linear's event type, e.g. issueMention), at, read_at (null when unread),
    /// actor (user, else bot, else external user). Issue notifications add issue
    /// {id, identifier, title} and comment {id, body}; project notifications add
    /// project {id, name}. JSON carries the full comment body; the table shows its
    /// first line.
    ///
    /// --all pages through the inbox, up to 1,000 (a note on stderr says when it
    /// stops there).
    ///
    /// Examples:
    ///   lineark notifications list --unread
    ///   lineark notifications list --all
    #[command(verbatim_doc_comment)]
    List {
        /// Only unread notifications.
        #[arg(long)]
        unread: bool,
        /// Maximum number of notifications to return (max 250).
        #[arg(short = 'l', long, default_value = "50", value_parser = clap::value_parser!(i64).range(1..=250), conflicts_with = "all")]
        limit: i64,
        /// Return the whole inbox (pages through it, up to 1,000).
        #[arg(long)]
        all: bool,
    },
    /// Mark inbox items read (or unread, with --undo), each with its whole group
    ///
    /// Acts on what `list` shows: Linear's inboxNotificationUpdate "changes read or
    /// snooze state for the authenticated user's group of related inbox
    /// notifications", given a notification UUID from the group. IDs are the `id` of
    /// `notifications list`; one argument may hold several, separated by spaces or
    /// commas.
    ///
    /// Sends one update per ID, in order. On the first failure it stops, says on
    /// stderr which IDs were done and which weren't sent, and exits with that error
    /// (with the not-found code, 5, when Linear doesn't know the ID).
    ///
    /// Output: one row per ID, the requested notification after the update, as
    /// `list` prints it.
    ///
    /// Examples:
    ///   lineark notifications read 3f2a… 9c1d…
    ///   lineark notifications read --undo 3f2a…
    #[command(verbatim_doc_comment)]
    Read {
        /// Notification IDs.
        #[arg(required = true, value_name = "ID")]
        ids: Vec<String>,
        /// Mark them (and their groups) unread instead.
        #[arg(long)]
        undo: bool,
    },
    /// Archive inbox items, each with its whole group (removes them from the inbox)
    ///
    /// Acts on what `list` shows: Linear's notificationArchiveAll "archives the
    /// authenticated user's active notifications for the selected entity or
    /// notification group", the group being named by one of its notification UUIDs.
    /// IDs are the `id` of `notifications list`; one argument may hold several,
    /// separated by spaces or commas.
    ///
    /// Sends one archive per ID, in order. On the first failure it stops, says on
    /// stderr which IDs were done and which weren't sent, and exits with that error
    /// (with the not-found code, 5, when Linear doesn't know the ID).
    ///
    /// Output: one row per ID, the requested notification as archived (as `list`
    /// prints it), or just {id} when Linear's answer doesn't include it.
    ///
    /// Example:
    ///   lineark notifications archive 3f2a… 9c1d…
    #[command(verbatim_doc_comment)]
    Archive {
        /// Notification IDs.
        #[arg(required = true, value_name = "ID")]
        ids: Vec<String>,
    },
}

/// Most notifications `list --all` returns.
const LIST_ALL_CAP: usize = 1_000;

/// Notifications fetched per request with `--all`.
const ALL_PAGE_SIZE: i64 = 250;

#[derive(Debug, Clone, Serialize, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = ExternalUser)]
#[serde(rename_all = "camelCase", default)]
struct ExternalUserRef {
    display_name: Option<String>,
    name: Option<String>,
}

/// The name of a notification's user actor.
#[derive(Debug, Clone, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct UserNameRef {
    name: Option<String>,
}

/// The name of a notification's bot actor.
#[derive(Debug, Clone, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = ActorBot)]
#[serde(rename_all = "camelCase", default)]
struct BotNameRef {
    name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentBodyRef {
    id: Option<String>,
    body: Option<String>,
}

/// One inbox notification as Linear returns it: the interface's fields, plus the
/// issue/comment or project of the concrete types the CLI knows.
#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(rename_all = "camelCase", default)]
struct InboxNode {
    #[graphql(typename)]
    #[serde(rename = "__typename")]
    kind: Option<String>,
    id: Option<String>,
    r#type: Option<String>,
    created_at: Option<String>,
    read_at: Option<String>,
    #[graphql(nested)]
    actor: Option<UserNameRef>,
    #[graphql(nested)]
    bot_actor: Option<BotNameRef>,
    #[graphql(nested)]
    external_user_actor: Option<ExternalUserRef>,
    #[graphql(on = IssueNotification, nested)]
    issue: Option<RelatedIssueRef>,
    #[graphql(on = IssueNotification, nested)]
    comment: Option<CommentBodyRef>,
    #[graphql(on = ProjectNotification, nested)]
    project: Option<ProjectRef>,
    /// A project notification's comment (e.g. on a project update), under its own
    /// key: one struct field can't sit in two fragments.
    #[graphql(on = ProjectNotification, nested, field = "comment")]
    project_comment: Option<CommentBodyRef>,
}

/// One notification as the commands print it.
#[derive(Debug, Serialize)]
struct NotificationRow {
    id: Option<String>,
    kind: Option<String>,
    #[serde(rename = "type")]
    kind_of_event: Option<String>,
    at: Option<String>,
    read_at: Option<String>,
    actor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    issue: Option<RelatedIssueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<CommentBodyRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<ProjectRef>,
}

impl From<InboxNode> for NotificationRow {
    fn from(n: InboxNode) -> Self {
        let actor = actor_name(
            n.actor.as_ref().and_then(|u| u.name.as_deref()),
            n.bot_actor.as_ref().and_then(|b| b.name.as_deref()),
        )
        .or_else(|| {
            n.external_user_actor
                .and_then(|e| e.display_name.or(e.name))
        });
        Self {
            id: n.id,
            kind: n.kind,
            kind_of_event: n.r#type,
            at: n.created_at,
            read_at: n.read_at,
            actor,
            issue: n.issue,
            comment: n.comment.or(n.project_comment),
            project: n.project,
        }
    }
}

/// A row of the human table.
#[derive(Debug, Serialize, Tabled)]
struct NotificationTableRow {
    id: String,
    #[tabled(rename = "type")]
    kind_of_event: String,
    at: String,
    read_at: String,
    actor: String,
    about: String,
    comment: String,
}

impl From<&NotificationRow> for NotificationTableRow {
    fn from(r: &NotificationRow) -> Self {
        let text = |v: &Option<String>| v.clone().unwrap_or_default();
        let about = if let Some(issue) = &r.issue {
            format!(
                "{} {}",
                issue.identifier.as_deref().unwrap_or(""),
                issue.title.as_deref().unwrap_or("")
            )
        } else if let Some(project) = &r.project {
            text(&project.name)
        } else {
            text(&r.kind)
        };
        let comment = r
            .comment
            .as_ref()
            .and_then(|c| c.body.as_deref())
            .and_then(|b| b.lines().next())
            .unwrap_or("")
            .to_string();
        Self {
            id: text(&r.id),
            kind_of_event: text(&r.kind_of_event),
            at: text(&r.at),
            read_at: text(&r.read_at),
            actor: text(&r.actor),
            about: about.trim().to_string(),
            comment,
        }
    }
}

fn print_rows(rows: &[NotificationRow], format: Format) {
    match format {
        Format::Json => output::print_one(&rows, format),
        Format::Human => {
            let table: Vec<NotificationTableRow> = rows.iter().map(Into::into).collect();
            output::print_table(&table, format);
        }
    }
}

/// What `read`/`archive` did to each id, for the progress note.
#[derive(Clone, Copy)]
enum Change {
    Read,
    Unread,
    Archive,
}

impl Change {
    fn done(self) -> &'static str {
        match self {
            Change::Read => "marked read",
            Change::Unread => "marked unread",
            Change::Archive => "archived",
        }
    }
}

/// The requested notification after `change`, or just its id when Linear's answer
/// doesn't include it (e.g. an archive that found the group already archived).
async fn apply(client: &Client, change: Change, id: &str) -> anyhow::Result<InboxNode> {
    let frame = |e| exit::framed(format!("notification {id}: "), e, "");
    let node = match change {
        Change::Read | Change::Unread => {
            let input = InboxNotificationUpdateInput {
                read: MaybeUndefined::Value(matches!(change, Change::Read)),
                ..Default::default()
            };
            client
                .inbox_notification_update::<Option<InboxNode>>(input, id.to_string())
                .await
                .map_err(frame)?
        }
        Change::Archive => {
            let input = NotificationEntityInput {
                id: MaybeUndefined::Value(id.to_string()),
                ..Default::default()
            };
            client
                .notification_archive_all::<InboxNode>(input)
                .await
                .map_err(frame)?
                .into_iter()
                .find(|n| n.id.as_deref() == Some(id))
        }
    };
    Ok(node.unwrap_or_else(|| InboxNode {
        id: Some(id.to_string()),
        ..Default::default()
    }))
}

/// One mutation per id, in order, stopping at the first failure (after a note on
/// stderr naming the ids done and those not sent).
async fn apply_each(
    client: &Client,
    change: Change,
    ids: &[String],
) -> anyhow::Result<Vec<NotificationRow>> {
    let mut rows = Vec::with_capacity(ids.len());
    for (i, id) in ids.iter().enumerate() {
        match apply(client, change, id).await {
            Ok(node) => rows.push(NotificationRow::from(node)),
            Err(e) => {
                if ids.len() > 1 {
                    let done = &ids[..i];
                    let rest = &ids[i + 1..];
                    let done = if done.is_empty() {
                        "none".to_string()
                    } else {
                        done.join(", ")
                    };
                    let mut note = format!("Note: {} before the error: {done}.", change.done());
                    if !rest.is_empty() {
                        note.push_str(&format!(" Not sent: {}.", rest.join(", ")));
                    }
                    eprintln!("{note}");
                }
                return Err(e);
            }
        }
    }
    Ok(rows)
}

pub async fn run(cmd: NotificationsCmd, client: &Client, format: Format) -> anyhow::Result<()> {
    match cmd.action {
        NotificationsAction::List { unread, limit, all } => {
            let mut query = client.inbox_notifications::<InboxNode>();
            if unread {
                query = query.unread_only(true);
            }
            let nodes = if all {
                let collected = query
                    .first(ALL_PAGE_SIZE)
                    .all(LIST_ALL_CAP)
                    .await
                    .map_err(anyhow::Error::from)?;
                if collected.truncated {
                    eprintln!("Note: stopped at {LIST_ALL_CAP} notifications; archive some to see the rest.");
                }
                collected.nodes
            } else {
                query.first(limit).await.map_err(anyhow::Error::from)?.nodes
            };
            let rows: Vec<NotificationRow> = nodes.into_iter().map(Into::into).collect();
            print_rows(&rows, format);
        }
        NotificationsAction::Read { ids, undo } => {
            let ids = split_ids(ids, "notification")?;
            let change = if undo { Change::Unread } else { Change::Read };
            let rows = apply_each(client, change, &ids).await?;
            print_rows(&rows, format);
        }
        NotificationsAction::Archive { ids } => {
            let ids = split_ids(ids, "notification")?;
            let rows = apply_each(client, Change::Archive, &ids).await?;
            print_rows(&rows, format);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_uses_fragments_for_concrete_fields() {
        let sel = <InboxNode as GraphQLFields>::selection();
        assert!(sel.contains("__typename"), "{sel}");
        assert!(sel.contains("... on IssueNotification {"), "{sel}");
        assert!(sel.contains("... on ProjectNotification {"), "{sel}");
        assert!(sel.contains("botActor {"), "{sel}");
        assert!(sel.contains("externalUserActor {"), "{sel}");
        assert!(sel.contains("projectComment: comment {"), "{sel}");
    }

    #[test]
    fn actor_falls_back_to_bot_then_external_user() {
        let external = || ExternalUserRef {
            display_name: Some("slack.person".into()),
            name: Some("Slack Person".into()),
        };
        let row = NotificationRow::from(InboxNode {
            external_user_actor: Some(external()),
            ..Default::default()
        });
        assert_eq!(row.actor.as_deref(), Some("slack.person"));
        let row = NotificationRow::from(InboxNode {
            external_user_actor: Some(ExternalUserRef {
                display_name: None,
                ..external()
            }),
            ..Default::default()
        });
        assert_eq!(row.actor.as_deref(), Some("Slack Person"));
        let row = NotificationRow::from(InboxNode {
            bot_actor: Some(BotNameRef {
                name: Some("GitHub".into()),
            }),
            external_user_actor: Some(external()),
            ..Default::default()
        });
        assert_eq!(row.actor.as_deref(), Some("GitHub"));
        let row = NotificationRow::from(InboxNode {
            actor: Some(UserNameRef {
                name: Some("Grace".into()),
            }),
            bot_actor: Some(BotNameRef {
                name: Some("GitHub".into()),
            }),
            ..Default::default()
        });
        assert_eq!(row.actor.as_deref(), Some("Grace"));
    }

    #[test]
    fn project_comment_fills_comment() {
        let row = NotificationRow::from(InboxNode {
            project_comment: Some(CommentBodyRef {
                id: Some("c".into()),
                body: Some("on the update".into()),
            }),
            ..Default::default()
        });
        assert_eq!(row.comment.and_then(|c| c.id).as_deref(), Some("c"));
    }

    #[test]
    fn table_shows_the_comment_first_line() {
        let row = NotificationRow::from(InboxNode {
            comment: Some(CommentBodyRef {
                id: Some("c".into()),
                body: Some("first\nsecond".into()),
            }),
            ..Default::default()
        });
        assert_eq!(NotificationTableRow::from(&row).comment, "first");
    }
}
