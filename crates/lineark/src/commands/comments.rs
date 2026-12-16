use anyhow::Context;
use clap::Args;
use lineark_sdk::generated::inputs::{CommentCreateInput, CommentFilter, CommentUpdateInput};
use lineark_sdk::generated::types::{ActorBot, Comment, User};
use lineark_sdk::{Client, GraphQLFields};
use serde::{Deserialize, Serialize};
use tabled::Tabled;

use super::helpers::{read_text_arg, resolve_issue_id, with_mention_hint};
use crate::output::{self, Format};

/// Manage comments.
#[derive(Debug, Args)]
pub struct CommentsCmd {
    #[command(subcommand)]
    pub action: CommentsAction,
}

#[derive(Debug, clap::Subcommand)]
pub enum CommentsAction {
    /// List all comments of an issue as a flat array, oldest first, with thread info
    ///
    /// Each comment has id, createdAt, updatedAt, user {id, name}, botActor {name},
    /// parentId (the thread's root comment; null for a root comment), resolvedAt
    /// (set on resolved thread roots) and body.
    ///
    /// Examples:
    ///   lineark comments list ENG-123
    ///   lineark comments list ENG-123 --all | jq length
    #[command(verbatim_doc_comment)]
    List {
        /// Issue identifier (e.g., ENG-123) or UUID.
        issue: String,
        /// Print at most N comments (the oldest N). A note on stderr says when more exist.
        #[arg(short = 'l', long, default_value_t = 50, conflicts_with = "all")]
        limit: usize,
        /// Print every comment of the issue.
        #[arg(long)]
        all: bool,
        /// Comments fetched per API request (for tests of the paging path).
        #[arg(long, hide = true, default_value_t = 250, value_parser = clap::value_parser!(i64).range(1..=250))]
        page_size: i64,
    },
    /// Create a comment on an issue
    ///
    /// Examples:
    ///   lineark comments create ENG-123 --body "Working on it"
    ///   lineark comments create ENG-123 --body "Fixed in PR #42"
    #[command(verbatim_doc_comment)]
    Create {
        /// Issue identifier (e.g., ENG-123) or UUID.
        issue: String,
        /// Comment body in markdown format. Use - to read from stdin.
        #[arg(long)]
        body: String,
    },
    /// Update a comment's body
    ///
    /// Examples:
    ///   lineark comments update COMMENT-UUID --body "Updated text"
    ///
    /// Backups: before replacing the body, lineark saves the current text to
    /// ~/.local/state/lineark/backups/comment/COMMENT-UUID/UTC-TIME.md (or under
    /// $XDG_STATE_HOME / $LINEARK_BACKUP_DIR; newest 50 kept, files are private)
    /// and prints the path as "backup". LINEARK_NO_BACKUP=1 turns this off.
    /// Restore: lineark comments update COMMENT-UUID --body - < BACKUP-FILE
    #[command(verbatim_doc_comment)]
    Update {
        /// Comment UUID.
        id: String,
        /// New comment body in markdown format. Use - to read from stdin.
        #[arg(long)]
        body: Option<String>,
    },
    /// Delete a comment
    ///
    /// Examples:
    ///   lineark comments delete COMMENT-UUID
    #[command(verbatim_doc_comment)]
    Delete {
        /// Comment UUID.
        id: String,
    },
    /// Resolve a comment thread
    ///
    /// Examples:
    ///   lineark comments resolve COMMENT-UUID
    ///   lineark comments resolve COMMENT-UUID --resolving-comment REPLY-UUID
    #[command(verbatim_doc_comment)]
    Resolve {
        /// Comment UUID (the thread root to resolve).
        id: String,
        /// Optional UUID of the reply comment that resolves this thread.
        #[arg(long)]
        resolving_comment: Option<String>,
    },
    /// Unresolve a previously resolved comment thread
    ///
    /// Examples:
    ///   lineark comments unresolve COMMENT-UUID
    #[command(verbatim_doc_comment)]
    Unresolve {
        /// Comment UUID.
        id: String,
    },
}

/// Lean result type for comment mutations.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentRef {
    id: Option<String>,
    body: Option<String>,
    resolved_at: Option<String>,
}

/// A comment's current body, read right before an update replaces it.
#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentText {
    id: Option<String>,
    body: Option<String>,
}

/// Lean comment type for `comments list`.
#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentRow {
    id: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
    #[graphql(nested)]
    user: Option<CommentUser>,
    #[graphql(nested)]
    bot_actor: Option<CommentBot>,
    #[graphql(nested)]
    parent: Option<CommentParent>,
    resolved_at: Option<String>,
    body: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct CommentUser {
    id: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = ActorBot)]
#[serde(rename_all = "camelCase", default)]
struct CommentBot {
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentParent {
    id: Option<String>,
}

/// One entry of `comments list` JSON output (thread parent flattened to `parentId`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommentListItem {
    id: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
    user: Option<CommentUser>,
    bot_actor: Option<CommentBot>,
    parent_id: Option<String>,
    resolved_at: Option<String>,
    body: Option<String>,
}

impl From<CommentRow> for CommentListItem {
    fn from(c: CommentRow) -> Self {
        Self {
            id: c.id,
            created_at: c.created_at,
            updated_at: c.updated_at,
            user: c.user,
            bot_actor: c.bot_actor,
            parent_id: c.parent.and_then(|p| p.id),
            resolved_at: c.resolved_at,
            body: c.body,
        }
    }
}

/// Human table row for `comments list`.
#[derive(Debug, Serialize, Tabled)]
struct CommentTableRow {
    time: String,
    author: String,
    thread: String,
    body: String,
}

impl From<&CommentListItem> for CommentTableRow {
    fn from(c: &CommentListItem) -> Self {
        let author = c
            .user
            .as_ref()
            .and_then(|u| u.name.clone())
            .or_else(|| c.bot_actor.as_ref().and_then(|b| b.name.clone()))
            .unwrap_or_default();
        let first_line = c.body.as_deref().unwrap_or("").lines().next().unwrap_or("");
        let body = if first_line.chars().count() > 80 {
            format!("{}…", first_line.chars().take(79).collect::<String>())
        } else {
            first_line.to_string()
        };
        let thread = if c.parent_id.is_some() {
            "reply"
        } else if c.resolved_at.is_some() {
            "resolved"
        } else {
            ""
        };
        Self {
            time: c.created_at.clone().unwrap_or_default(),
            author,
            thread: thread.to_string(),
            body,
        }
    }
}

/// Every comment of an issue, oldest first. Pages through all of them so the
/// order is right no matter how Linear orders a page.
async fn fetch_issue_comments(
    client: &Client,
    issue_id: &str,
    page_size: i64,
) -> anyhow::Result<Vec<CommentRow>> {
    let filter: CommentFilter =
        serde_json::from_value(serde_json::json!({ "issue": { "id": { "eq": issue_id } } }))
            .expect("valid CommentFilter");
    let mut comments = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut query = client
            .comments::<CommentRow>()
            .filter(filter.clone())
            .first(page_size);
        if let Some(cursor) = after.take() {
            query = query.after(cursor);
        }
        let conn = query.send().await.map_err(anyhow::Error::from)?;
        comments.extend(conn.nodes);
        match conn.page_info.end_cursor {
            Some(cursor) if conn.page_info.has_next_page => after = Some(cursor),
            _ => break,
        }
    }
    // Ties (same millisecond) fall back to the id, so the order is stable.
    comments.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(comments)
}

pub async fn run(cmd: CommentsCmd, client: &Client, format: Format) -> anyhow::Result<()> {
    match cmd.action {
        CommentsAction::List {
            issue,
            limit,
            all,
            page_size,
        } => {
            let issue_id = resolve_issue_id(client, &issue).await?;
            let mut comments: Vec<CommentListItem> =
                fetch_issue_comments(client, &issue_id, page_size)
                    .await?
                    .into_iter()
                    .map(CommentListItem::from)
                    .collect();
            if !all && comments.len() > limit {
                eprintln!(
                    "Showing the oldest {limit} of {} comments; use --all for every comment.",
                    comments.len()
                );
                comments.truncate(limit);
            }
            match format {
                Format::Json => {
                    println!("{}", serde_json::to_string_pretty(&comments).unwrap());
                }
                Format::Human => {
                    let rows: Vec<CommentTableRow> =
                        comments.iter().map(CommentTableRow::from).collect();
                    output::print_table(&rows, format);
                }
            }
        }
        CommentsAction::Create { issue, body } => {
            let body = read_text_arg(Some(body))?.unwrap_or_default();
            // Resolve the issue identifier to a UUID if needed.
            let issue_id = resolve_issue_id(client, &issue).await?;

            let input = CommentCreateInput {
                body: body.into(),
                issue_id: issue_id.into(),
                ..Default::default()
            };

            let comment = client
                .comment_create::<CommentRef>(input)
                .await
                .map_err(|e| with_mention_hint(anyhow::Error::from(e)))?;

            output::print_one(&comment, format);
        }
        CommentsAction::Update { id, body } => {
            let body = read_text_arg(body)?;
            if body.is_none() {
                anyhow::bail!("No update fields provided. Use --body to set the new comment body.");
            }

            let input = CommentUpdateInput {
                body: body.into(),
                ..Default::default()
            };

            let backup = if crate::backup::disabled() {
                None
            } else {
                let current = client
                    .comment::<CommentText>()
                    .id(id.clone())
                    .send()
                    .await
                    .context("Could not read the current body to back it up")?;
                let key = current.id.clone().unwrap_or_else(|| id.clone());
                crate::backup::save("comment", &key, current.body.as_deref().unwrap_or(""))?
            };

            let comment = client
                .comment_update::<CommentRef>(input, id)
                .send()
                .await
                .map_err(|e| with_mention_hint(anyhow::Error::from(e)))?;

            output::print_one_with_backups(&comment, &[("backup", backup)], format);
        }
        CommentsAction::Delete { id } => {
            client
                .comment_delete(id)
                .await
                .map_err(anyhow::Error::from)?;

            output::print_one(&serde_json::json!({ "success": true }), format);
        }
        CommentsAction::Resolve {
            id,
            resolving_comment,
        } => {
            let mut resolve = client.comment_resolve::<CommentRef>(id);
            if let Some(reply) = resolving_comment {
                resolve = resolve.resolving_comment_id(reply);
            }
            let comment = resolve.send().await.map_err(anyhow::Error::from)?;

            output::print_one(&comment, format);
        }
        CommentsAction::Unresolve { id } => {
            let comment = client
                .comment_unresolve::<CommentRef>(id)
                .await
                .map_err(anyhow::Error::from)?;

            output::print_one(&comment, format);
        }
    }
    Ok(())
}
