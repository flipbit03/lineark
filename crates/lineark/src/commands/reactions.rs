use clap::Args;
use lineark_sdk::generated::inputs::ReactionCreateInput;
use lineark_sdk::generated::types::{Comment, Issue, Reaction, User};
use lineark_sdk::{Client, GraphQLFields};
use serde::{Deserialize, Serialize};

use super::helpers::{ensure_single_id, lookup_issue, viewer_id, IssueIdentifier};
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
    /// EMOJI is sent as given: a Unicode emoji, a standard name or shortcode (+1,
    /// eyes, :thumbsup:), or the name of a custom workspace emoji. Standard emoji are
    /// stored by canonical name (👍 → `+1`); 👍, `+1` and `:thumbsup:` all match it.
    /// Custom emoji match by exact name. `add` prints the stored form ("emoji").
    /// When nothing matches, the note on stderr lists your reactions there.
    ///
    /// Output: {id, emoji, target: {type: "comment"|"issue", id}}.
    ///
    /// Examples:
    ///   lineark reactions add 👍 --comment COMMENT-UUID
    ///   lineark reactions add eyes --issue ENG-123
    #[command(verbatim_doc_comment)]
    Add {
        /// The emoji: Unicode, a standard name or shortcode, or a custom emoji's name.
        emoji: String,
        #[command(flatten)]
        target: Target,
    },
    /// Remove your emoji reaction from a comment or an issue (idempotent)
    ///
    /// Only your own reaction is ever removed. If you have no reaction with that emoji
    /// there, it prints a note on stderr and exits 0, with nothing on stdout when
    /// there was nothing to remove: the requested end state already holds. The note
    /// lists the stored names of your other reactions there, if any.
    ///
    /// Standard emoji are stored by canonical name (👍 → `+1`); 👍, `+1` and
    /// `:thumbsup:` all match it. Custom emoji match by exact name.
    ///
    /// Output: the removed reaction, {id, emoji, target: {type, id}}.
    ///
    /// Examples:
    ///   lineark reactions remove 👍 --comment COMMENT-UUID
    ///   lineark reactions remove eyes --issue ENG-123
    #[command(verbatim_doc_comment)]
    Remove {
        /// The emoji: Unicode, a standard name or shortcode, or a custom emoji's name.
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
    identifier: Option<String>,
    #[graphql(nested)]
    reactions: Option<Vec<ReactionRef>>,
}

impl IssueIdentifier for IssueReactions {
    fn current_identifier(&self) -> Option<&str> {
        self.identifier.as_deref()
    }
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
            let issue = lookup_issue::<IssueReactions>(client, id).await?;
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

/// Whether the EMOJI argument `given` names the stored reaction emoji `stored`.
/// Linear stores standard emoji by canonical name (👍 as `+1`), so a Unicode emoji
/// matches its shortcodes, and a shortcode (`thumbsup`, `:thumbsup:`) matches the
/// emoji's other shortcodes and its Unicode form. Custom workspace emoji, unknown to
/// the emoji table, match only exactly.
fn emoji_matches(given: &str, stored: &str) -> bool {
    if given == stored {
        return true;
    }
    let code = given
        .strip_prefix(':')
        .and_then(|g| g.strip_suffix(':'))
        .unwrap_or(given);
    [emojis::get(given), emojis::get_by_shortcode(code)]
        .into_iter()
        .flatten()
        .any(|e| e.as_str() == stored || e.shortcodes().any(|name| name == stored))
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
        .filter(|r| r.emoji.as_deref().is_some_and(|e| emoji_matches(&emoji, e)))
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
        // Linear returns your existing reaction when it stores EMOJI under a name the
        // emoji table doesn't know (e.g. an alias of its own).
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

#[cfg(test)]
mod tests {
    use super::emoji_matches;

    #[test]
    fn standard_emoji_match_their_canonical_name() {
        for given in ["+1", "👍", ":thumbsup:", "thumbsup", ":+1:"] {
            assert!(emoji_matches(given, "+1"), "{given}");
        }
        assert!(emoji_matches("👀", "eyes"));
        assert!(emoji_matches(":eyes:", "👀"));
        assert!(!emoji_matches("👀", "+1"));
        assert!(!emoji_matches("eyes", "+1"));
    }

    #[test]
    fn custom_emoji_match_exactly() {
        assert!(emoji_matches("partyparrot", "partyparrot"));
        assert!(!emoji_matches(":partyparrot:", "partyparrot"));
        assert!(!emoji_matches("partyparrot", "parrot"));
    }
}
