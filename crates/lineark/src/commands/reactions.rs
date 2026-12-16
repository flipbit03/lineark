use clap::Args;
use lineark_sdk::generated::inputs::ReactionCreateInput;
use lineark_sdk::generated::types::{Comment, Issue, Reaction, User};
use lineark_sdk::{Client, GraphQLFields};
use serde::{Deserialize, Serialize};

use super::helpers::{ensure_single_id, viewer_id};
use crate::output::{self, Format};

/// React to comments and issues with an emoji.
#[derive(Debug, Args)]
pub struct ReactionsCmd {
    #[command(subcommand)]
    pub action: ReactionsAction,
}

#[derive(Debug, clap::Subcommand)]
pub enum ReactionsAction {
    /// Add your emoji reaction to a comment or an issue (idempotent)
    ///
    /// Reads the target's reactions first. If you already have that emoji there, it
    /// prints your existing reaction, sends nothing, and says so on stderr. Otherwise
    /// it creates the reaction.
    ///
    /// EMOJI is sent as given: a standard emoji name or alias (+1, eyes), a Unicode
    /// emoji, or the name of a custom workspace emoji. Linear may store a name or the
    /// Unicode emoji; `add` prints the stored form ("emoji"), and `add` and `remove`
    /// compare EMOJI with the stored form exactly. When nothing matches, the note on
    /// stderr lists the names of your reactions there.
    ///
    /// Output: {id, emoji, target: {type: "comment"|"issue", id}}.
    ///
    /// Examples:
    ///   lineark reactions add 👍 --comment COMMENT-UUID
    ///   lineark reactions add eyes --issue ENG-123
    #[command(verbatim_doc_comment)]
    Add {
        /// The emoji: a name or alias (+1, eyes), a Unicode emoji, or a custom emoji's name.
        emoji: String,
        #[command(flatten)]
        target: Target,
    },
    /// Remove your emoji reaction from a comment or an issue (idempotent)
    ///
    /// Only your own reaction is ever removed. If you have no reaction with that emoji
    /// there, it prints a note on stderr, prints nothing on stdout, and exits 0: the
    /// requested end state already holds. The note lists the stored names of your
    /// other reactions there, if any (see `reactions add --help` on emoji forms).
    ///
    /// Output: the removed reaction, {id, emoji, target: {type, id}}.
    ///
    /// Examples:
    ///   lineark reactions remove 👍 --comment COMMENT-UUID
    ///   lineark reactions remove eyes --issue ENG-123
    #[command(verbatim_doc_comment)]
    Remove {
        /// The emoji, compared exactly with the stored form.
        emoji: String,
        #[command(flatten)]
        target: Target,
    },
}

/// What to react to: exactly one of a comment or an issue.
#[derive(Debug, Args)]
#[group(id = "target", required = true, multiple = false)]
pub struct Target {
    /// Comment UUID (as printed by `comments list`).
    #[arg(long, value_name = "ID")]
    comment: Option<String>,
    /// Issue identifier (e.g., ENG-123) or UUID.
    #[arg(long, value_name = "ID")]
    issue: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct UserIdRef {
    id: Option<String>,
}

/// One reaction: its id, the stored emoji and who reacted.
#[derive(Debug, Default, Clone, Deserialize, GraphQLFields)]
#[graphql(full_type = Reaction)]
#[serde(rename_all = "camelCase", default)]
struct ReactionRef {
    id: Option<String>,
    emoji: Option<String>,
    #[graphql(nested)]
    user: Option<UserIdRef>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentReactions {
    id: Option<String>,
    #[graphql(nested)]
    reactions: Option<Vec<ReactionRef>>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase", default)]
struct IssueReactions {
    id: Option<String>,
    #[graphql(nested)]
    reactions: Option<Vec<ReactionRef>>,
}

/// What the commands print: `{id, emoji, target: {type, id}}`.
#[derive(Debug, Serialize)]
struct ReactionOut {
    id: Option<String>,
    emoji: Option<String>,
    target: TargetOut,
}

#[derive(Debug, Clone, Serialize)]
struct TargetOut {
    #[serde(rename = "type")]
    kind: &'static str,
    id: String,
}

/// The target's reactions, read right before deciding what to send.
struct TargetState {
    target: TargetOut,
    /// The target as the user gave it, for notes (`comment <uuid>`, `issue ENG-1`).
    label: String,
    reactions: Vec<ReactionRef>,
}

async fn read_target(client: &Client, target: &Target) -> anyhow::Result<TargetState> {
    match (&target.comment, &target.issue) {
        (Some(id), None) => {
            ensure_single_id(id)?;
            let comment = client
                .comment::<CommentReactions>()
                .id(id.clone())
                .send()
                .await
                .map_err(anyhow::Error::from)?;
            Ok(TargetState {
                target: TargetOut {
                    kind: "comment",
                    id: comment.id.unwrap_or_else(|| id.clone()),
                },
                label: format!("comment {id}"),
                reactions: comment.reactions.unwrap_or_default(),
            })
        }
        (None, Some(id)) => {
            ensure_single_id(id)?;
            // `issue(id:)` takes an identifier or a UUID.
            let issue = client
                .issue::<IssueReactions>(id.clone())
                .await
                .map_err(anyhow::Error::from)?;
            Ok(TargetState {
                target: TargetOut {
                    kind: "issue",
                    id: issue.id.unwrap_or_else(|| id.clone()),
                },
                label: format!("issue {id}"),
                reactions: issue.reactions.unwrap_or_default(),
            })
        }
        // clap's `target` group requires exactly one.
        _ => unreachable!("exactly one of --comment and --issue"),
    }
}

fn print_reaction(r: &ReactionRef, target: &TargetOut, verb: &str, format: Format) {
    let out = ReactionOut {
        id: r.id.clone(),
        emoji: r.emoji.clone(),
        target: target.clone(),
    };
    match format {
        Format::Json => output::print_one(&out, format),
        Format::Human => println!(
            "{verb} {} {} {} (reaction {})",
            out.emoji.as_deref().unwrap_or(""),
            out.target.kind,
            out.target.id,
            out.id.as_deref().unwrap_or("")
        ),
    }
}

/// The stored emoji of `reactions`, for notes: `+1, eyes`.
fn emoji_list(reactions: &[&ReactionRef]) -> String {
    let mut names: Vec<&str> = reactions
        .iter()
        .filter_map(|r| r.emoji.as_deref())
        .collect();
    names.sort_unstable();
    names.dedup();
    names.join(", ")
}

pub async fn run(cmd: ReactionsCmd, client: &Client, format: Format) -> anyhow::Result<()> {
    let (adding, emoji, target) = match cmd.action {
        ReactionsAction::Add { emoji, target } => (true, emoji, target),
        ReactionsAction::Remove { emoji, target } => (false, emoji, target),
    };
    if emoji.trim().is_empty() {
        anyhow::bail!("EMOJI can't be empty.");
    }
    let state = read_target(client, &target).await?;
    let viewer = viewer_id(client).await?;
    let mine: Vec<&ReactionRef> = state
        .reactions
        .iter()
        .filter(|r| r.user.as_ref().and_then(|u| u.id.as_deref()) == Some(viewer.as_str()))
        .collect();
    let matching: Vec<&ReactionRef> = mine
        .iter()
        .copied()
        .filter(|r| r.emoji.as_deref() == Some(emoji.as_str()))
        .collect();

    if adding {
        if let Some(existing) = matching.first() {
            eprintln!(
                "Note: you already reacted {emoji} on {}; nothing sent.",
                state.label
            );
            print_reaction(existing, &state.target, "Reacted", format);
            return Ok(());
        }
        let mut input = ReactionCreateInput {
            emoji: emoji.clone(),
            ..Default::default()
        };
        match state.target.kind {
            "comment" => input.comment_id = state.target.id.clone().into(),
            _ => input.issue_id = state.target.id.clone().into(),
        }
        let created = client
            .reaction_create::<ReactionRef>(input)
            .await
            .map_err(anyhow::Error::from)?;
        // Linear returns the existing reaction when the emoji is stored in another
        // form (e.g. a name for a Unicode emoji).
        if created.id.is_some() && mine.iter().any(|r| r.id == created.id) {
            eprintln!(
                "Note: you already reacted {emoji} on {} (stored as {}).",
                state.label,
                created.emoji.as_deref().unwrap_or("?")
            );
        }
        print_reaction(&created, &state.target, "Reacted", format);
        return Ok(());
    }

    if matching.is_empty() {
        let others = if mine.is_empty() {
            String::new()
        } else {
            format!(" Your reactions there: {}.", emoji_list(&mine))
        };
        eprintln!(
            "Note: no {emoji} reaction of yours on {}.{others}",
            state.label
        );
        return Ok(());
    }
    for r in &matching {
        let id =
            r.id.clone()
                .ok_or_else(|| anyhow::anyhow!("Linear returned a reaction without an id"))?;
        client
            .reaction_delete(id)
            .await
            .map_err(anyhow::Error::from)?;
    }
    print_reaction(matching[0], &state.target, "Removed", format);
    Ok(())
}
