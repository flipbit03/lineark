use clap::Args;
use lineark_sdk::generated::inputs::{TeamCreateInput, TeamMembershipCreateInput, TeamUpdateInput};
use lineark_sdk::generated::types::{Team, TeamMembership, User};
use lineark_sdk::{Client, Connection, GraphQLFields, LinearError};
use serde::{Deserialize, Serialize};
use tabled::Tabled;

use super::helpers::{
    read_text_arg, resolve_team_id, resolve_team_id_exact, resolve_user_id_or_me, StateRef,
};
use crate::output::{self, Format, Nodes};

/// Manage teams.
#[derive(Debug, Args)]
pub struct TeamsCmd {
    #[command(subcommand)]
    pub action: TeamsAction,
}

#[derive(Debug, clap::Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum TeamsAction {
    /// List all teams.
    List,
    /// Show full details for a single team, including members, workflow states and settings
    ///
    /// Includes the team's workflow states as a flat "states" array of
    /// {id, name, type, position}, sorted by type (triage, backlog, unstarted,
    /// started, completed, canceled) then position, plus defaultIssueState and
    /// triageIssueState ({id, name}).
    ///
    /// Lists (members, workflow states) show the first 250 entries; a note on stderr
    /// says when there are more.
    ///
    /// Examples:
    ///   lineark teams read ENG
    ///   lineark teams read "Engineering"
    ///   lineark teams read TEAM-UUID
    #[command(verbatim_doc_comment)]
    Read {
        /// Team key, name (or a unique name prefix), or UUID.
        id: String,
    },
    /// Create a new team
    ///
    /// Examples:
    ///   lineark teams create "Backend"
    ///   lineark teams create "Frontend" --key FE --description "Frontend team"
    ///   lineark teams create "Platform" --cycles-enabled --triage-enabled
    #[command(verbatim_doc_comment)]
    Create {
        /// Team name.
        name: String,
        /// Team key (auto-generated from name if omitted).
        #[arg(long)]
        key: Option<String>,
        /// Team description. Use - to read from stdin.
        #[arg(long)]
        description: Option<String>,
        /// Team icon.
        #[arg(long)]
        icon: Option<String>,
        /// Team color (hex code).
        #[arg(long)]
        color: Option<String>,
        /// Team timezone (e.g. "America/New_York").
        #[arg(long)]
        timezone: Option<String>,
        /// Make the team private.
        #[arg(long)]
        private: Option<bool>,
        /// Enable cycles for the team.
        #[arg(long)]
        cycles_enabled: Option<bool>,
        /// Enable triage mode for the team.
        #[arg(long)]
        triage_enabled: Option<bool>,
    },
    /// Update an existing team
    ///
    /// Examples:
    ///   lineark teams update ENG --description "Updated description"
    ///   lineark teams update "Backend" --name "Backend Services"
    #[command(verbatim_doc_comment)]
    Update {
        /// Team key, name (or a unique name prefix), or UUID.
        id: String,
        /// New team name.
        #[arg(long)]
        name: Option<String>,
        /// New team key.
        #[arg(long)]
        key: Option<String>,
        /// New team description. Use - to read from stdin.
        #[arg(long)]
        description: Option<String>,
        /// New team icon.
        #[arg(long)]
        icon: Option<String>,
        /// New team color (hex code).
        #[arg(long)]
        color: Option<String>,
        /// New team timezone.
        #[arg(long)]
        timezone: Option<String>,
        /// Whether the team is private.
        #[arg(long)]
        private: Option<bool>,
        /// Whether cycles are enabled.
        #[arg(long)]
        cycles_enabled: Option<bool>,
        /// Whether triage mode is enabled.
        #[arg(long)]
        triage_enabled: Option<bool>,
    },
    /// Delete a team
    ///
    /// Examples:
    ///   lineark teams delete ENG
    ///   lineark teams delete TEAM-UUID
    #[command(verbatim_doc_comment)]
    Delete {
        /// Team key, name (or a unique name prefix), or UUID (exact: no prefix matching when deleting).
        id: String,
    },
    /// Manage team members.
    Members {
        #[command(subcommand)]
        action: MembersAction,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum MembersAction {
    /// Add a user to a team
    ///
    /// Examples:
    ///   lineark teams members add ENG --user me
    ///   lineark teams members add "Backend" --user "alice"
    #[command(verbatim_doc_comment)]
    Add {
        /// Team key, name (or a unique name prefix), or UUID.
        team: String,
        /// User name, display name, UUID, or `me`.
        #[arg(long)]
        user: String,
    },
    /// Remove a user from a team
    ///
    /// Examples:
    ///   lineark teams members remove ENG --user me
    ///   lineark teams members remove "Backend" --user "alice"
    #[command(verbatim_doc_comment)]
    Remove {
        /// Team key, name (or a unique name prefix), or UUID.
        team: String,
        /// User name, display name, UUID, or `me`.
        #[arg(long)]
        user: String,
    },
}

// ── List row ─────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Tabled)]
pub struct TeamRow {
    pub id: String,
    pub key: String,
    pub name: String,
}

// ── Lean types ───────────────────────────────────────────────────────────

/// Lean result type for team mutations.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase", default)]
struct TeamRef {
    id: Option<String>,
    key: Option<String>,
    name: Option<String>,
}

/// Full team detail for `teams read`.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase", default)]
struct TeamDetail {
    id: Option<String>,
    key: Option<String>,
    name: Option<String>,
    description: Option<String>,
    icon: Option<String>,
    color: Option<String>,
    private: Option<bool>,
    cycles_enabled: Option<bool>,
    triage_enabled: Option<bool>,
    timezone: Option<String>,
    #[graphql(nested, args(first = 250))]
    members: Option<Nodes<TeamMemberRef>>,
    #[graphql(nested)]
    default_issue_state: Option<StateRef>,
    #[graphql(nested)]
    triage_issue_state: Option<StateRef>,
    #[graphql(nested, args(first = 250))]
    states: Option<Nodes<StateDetail>>,
}

/// Stderr notes for the lists of `team` that have more entries than were read.
fn truncation_notes(team: &TeamDetail) -> Vec<String> {
    let entity = team
        .key
        .as_deref()
        .or(team.id.as_deref())
        .unwrap_or("the team");
    output::truncation_notes(
        entity,
        &[
            ("members", output::is_cut(&team.members)),
            ("workflow states", output::is_cut(&team.states)),
        ],
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields, Tabled)]
#[graphql(full_type = lineark_sdk::generated::types::WorkflowState)]
#[serde(rename_all = "camelCase", default)]
struct StateDetail {
    #[tabled(display_with = "output::display_opt")]
    id: Option<String>,
    #[tabled(display_with = "output::display_opt")]
    name: Option<String>,
    #[tabled(rename = "type", display_with = "output::display_opt")]
    r#type: Option<String>,
    #[tabled(display_with = "output::display_opt")]
    position: Option<f64>,
}

/// Linear's workflow order of state types; unknown types go last.
const STATE_TYPE_ORDER: &[&str] = &[
    "triage",
    "backlog",
    "unstarted",
    "started",
    "completed",
    "canceled",
];

/// Sort states by type (in workflow order), then position.
fn sort_states(states: &mut [StateDetail]) {
    let rank = |t: &Option<String>| {
        t.as_deref()
            .and_then(|t| STATE_TYPE_ORDER.iter().position(|o| *o == t))
            .unwrap_or(STATE_TYPE_ORDER.len())
    };
    states.sort_by(|a, b| {
        rank(&a.r#type)
            .cmp(&rank(&b.r#type))
            // Keeps each unknown type together.
            .then_with(|| a.r#type.cmp(&b.r#type))
            .then(
                a.position
                    .unwrap_or(f64::MAX)
                    .total_cmp(&b.position.unwrap_or(f64::MAX)),
            )
    });
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct TeamMemberRef {
    id: Option<String>,
    name: Option<String>,
    display_name: Option<String>,
}

/// Lean result type for team membership mutations.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = TeamMembership)]
#[serde(rename_all = "camelCase", default)]
struct TeamMembershipRef {
    id: Option<String>,
}

// ── Command dispatch ────────────────────────────────────────────────────

pub async fn run(cmd: TeamsCmd, client: &Client, format: Format) -> anyhow::Result<()> {
    match cmd.action {
        TeamsAction::List => {
            let conn = client
                .teams::<Team>()
                .first(250)
                .send()
                .await
                .map_err(anyhow::Error::from)?;

            let rows: Vec<TeamRow> = conn
                .nodes
                .iter()
                .map(|t| TeamRow {
                    id: t.id.clone().unwrap_or_default(),
                    key: t.key.clone().unwrap_or_default(),
                    name: t.name.clone().unwrap_or_default(),
                })
                .collect();

            output::print_table(&rows, format);
        }
        TeamsAction::Read { id } => {
            let team_id = resolve_team_id(client, &id).await?;
            let mut team = client
                .team::<TeamDetail>(team_id)
                .await
                .map_err(anyhow::Error::from)?;
            if let Some(states) = team.states.as_mut() {
                sort_states(&mut states.0.nodes);
            }
            let notes = truncation_notes(&team);
            match format {
                Format::Json => output::print_one(&team, format),
                Format::Human => {
                    let states = team.states.take().map(|s| s.0.nodes).unwrap_or_default();
                    output::print_one(&team, format);
                    println!("\nStates:");
                    output::print_table(&states, format);
                }
            }
            for note in notes {
                eprintln!("{note}");
            }
        }
        TeamsAction::Create {
            name,
            key,
            description,
            icon,
            color,
            timezone,
            private,
            cycles_enabled,
            triage_enabled,
        } => {
            let description = read_text_arg(description)?;
            let input = TeamCreateInput {
                name,
                key: key.into(),
                description: description.into(),
                icon: icon.into(),
                color: color.into(),
                timezone: timezone.into(),
                cycles_enabled: cycles_enabled.into(),
                triage_enabled: triage_enabled.into(),
                ..Default::default()
            };

            let mut team = client
                .team_create::<TeamRef>(input)
                .send()
                .await
                .map_err(anyhow::Error::from)?;

            // Linear no longer exposes `private` on TeamCreateInput in its public
            // schema (only on TeamUpdateInput), so privacy is applied right after
            // creation. New teams are public by default, so only `true` needs it.
            // If that step fails (e.g. the plan lacks private teams), delete the
            // just-created team so we don't leave behind a public team the user
            // never asked for.
            if private == Some(true) {
                let team_id = team.id.clone().ok_or_else(|| {
                    anyhow::anyhow!(
                        "Team was created but Linear returned no ID; cannot make it private"
                    )
                })?;
                let input = TeamUpdateInput {
                    private: true.into(),
                    ..Default::default()
                };
                match client
                    .team_update::<TeamRef>(input, team_id.clone())
                    .send()
                    .await
                {
                    Ok(updated) => team = updated,
                    // Network/5xx/rate-limit errors are ambiguous: the update may
                    // have landed. Never delete in that case; tell the user instead.
                    // GraphQL errors below 500, forbidden, `success: false` and other
                    // 4xx responses mean Linear definitely rejected it.
                    Err(update_err)
                        if !match &update_err {
                            // A partial result means the update ran.
                            LinearError::GraphQL {
                                status, partial, ..
                            } => *status < 500 && partial.is_none(),
                            LinearError::Forbidden { .. } | LinearError::MutationFailed { .. } => {
                                true
                            }
                            LinearError::HttpError { status, .. } => (400..500).contains(status),
                            _ => false,
                        } =>
                    {
                        // Deliberately a plain error (exit 1), not the cause's class: a
                        // script that retries on 6 (rate limited) would create a second
                        // team. The text says what to check.
                        return Err(anyhow::anyhow!(
                            "Team {} was created, but making it private may not have applied: {}. \
                             Check with `lineark teams read {}` and, if needed, run \
                             `lineark teams update {} --private true`.",
                            team_id,
                            update_err,
                            team_id,
                            team_id
                        ));
                    }
                    // Linear rejected the update (e.g. plan lacks private teams).
                    Err(update_err) => {
                        return Err(match client.team_delete(team_id.clone()).await {
                            // Nothing was left behind: keep the refusal's class (4, 7, …).
                            Ok(_) => crate::exit::framed(
                                "Could not make the team private, so it was not kept: ",
                                update_err,
                                "",
                            ),
                            // A public team was left behind: exit 1, like the ambiguous case.
                            Err(delete_err) => anyhow::anyhow!(
                                "Team {} was created but could not be made private: {}. \
                                 Deleting it also failed ({}); it still exists as a public team.",
                                team_id,
                                update_err,
                                delete_err
                            ),
                        });
                    }
                }
            }

            output::print_one(&team, format);
        }
        TeamsAction::Update {
            id,
            name,
            key,
            description,
            icon,
            color,
            timezone,
            private,
            cycles_enabled,
            triage_enabled,
        } => {
            let description = read_text_arg(description)?;
            if name.is_none()
                && key.is_none()
                && description.is_none()
                && icon.is_none()
                && color.is_none()
                && timezone.is_none()
                && private.is_none()
                && cycles_enabled.is_none()
                && triage_enabled.is_none()
            {
                return Err(anyhow::anyhow!(
                    "No update fields provided. Use --name, --key, --description, --icon, --color, --timezone, --private, --cycles-enabled, or --triage-enabled."
                ));
            }

            let team_id = resolve_team_id(client, &id).await?;

            let input = TeamUpdateInput {
                name: name.into(),
                key: key.into(),
                description: description.into(),
                icon: icon.into(),
                color: color.into(),
                timezone: timezone.into(),
                private: private.into(),
                cycles_enabled: cycles_enabled.into(),
                triage_enabled: triage_enabled.into(),
                ..Default::default()
            };

            let team = client
                .team_update::<TeamRef>(input, team_id)
                .send()
                .await
                .map_err(anyhow::Error::from)?;

            output::print_one(&team, format);
        }
        TeamsAction::Delete { id } => {
            // No prefix matching: a prefix shouldn't pick what gets deleted.
            let team_id = resolve_team_id_exact(client, &id).await?;

            let result = client
                .team_delete(team_id)
                .await
                .map_err(anyhow::Error::from)?;

            output::print_one(
                &output::delete_result(result.success, result.entity_id),
                format,
            );
        }
        TeamsAction::Members { action } => match action {
            MembersAction::Add { team, user } => {
                let team_id = resolve_team_id(client, &team).await?;
                let user_id = resolve_user_id_or_me(client, &user).await?;

                let input = TeamMembershipCreateInput {
                    team_id,
                    user_id,
                    ..Default::default()
                };

                let membership = client
                    .team_membership_create::<TeamMembershipRef>(input)
                    .await
                    .map_err(anyhow::Error::from)?;

                output::print_one(&membership, format);
            }
            MembersAction::Remove { team, user } => {
                let team_id = resolve_team_id(client, &team).await?;
                let user_id = resolve_user_id_or_me(client, &user).await?;

                // Fetch team members to find the membership ID for this user.
                let team_detail = client
                    .team::<TeamDetail>(team_id)
                    .await
                    .map_err(anyhow::Error::from)?;

                let empty = Vec::new();
                let member_nodes = team_detail
                    .members
                    .as_ref()
                    .map(|m| &m.0.nodes)
                    .unwrap_or(&empty);
                let found_member = member_nodes
                    .iter()
                    .any(|m| m.id.as_deref() == Some(&user_id));

                if !found_member {
                    return Err(anyhow::anyhow!("User is not a member of this team"));
                }

                // Look up the TeamMembership entity via the team's memberships query.
                // The team detail gives us User nodes, but we need the TeamMembership ID.
                // We need to query team memberships directly to find the one for this user.
                let team_with_memberships = client
                    .team::<TeamMembershipLookup>(team_detail.id.clone().unwrap_or_default())
                    .await
                    .map_err(anyhow::Error::from)?;

                let membership_id = team_with_memberships
                    .memberships
                    .as_ref()
                    .and_then(|m| {
                        m.nodes.iter().find(|tm| {
                            tm.user
                                .as_ref()
                                .and_then(|u| u.id.as_deref())
                                .is_some_and(|uid| uid == user_id)
                        })
                    })
                    .and_then(|tm| tm.id.clone())
                    .ok_or_else(|| {
                        anyhow::anyhow!("Could not find team membership for this user")
                    })?;

                let result = client
                    .team_membership_delete(membership_id)
                    .send()
                    .await
                    .map_err(anyhow::Error::from)?;

                output::print_one(
                    &output::delete_result(result.success, result.entity_id),
                    format,
                );
            }
        },
    }
    Ok(())
}

// ── Internal types for membership lookup ────────────────────────────────

/// Used internally to look up TeamMembership IDs for a team.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase", default)]
struct TeamMembershipLookup {
    id: Option<String>,
    #[graphql(nested)]
    memberships: Option<Connection<TeamMembershipNode>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = TeamMembership)]
#[serde(rename_all = "camelCase", default)]
struct TeamMembershipNode {
    id: Option<String>,
    #[graphql(nested)]
    user: Option<TeamMembershipUserRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct TeamMembershipUserRef {
    id: Option<String>,
}

#[cfg(test)]
mod state_tests {
    use super::*;

    fn st(name: &str, ty: &str, pos: f64) -> StateDetail {
        StateDetail {
            id: None,
            name: Some(name.into()),
            r#type: Some(ty.into()),
            position: Some(pos),
        }
    }

    #[test]
    fn states_sort_by_type_then_position() {
        let mut states = vec![
            st("Canceled", "canceled", 0.0),
            st("Done", "completed", 1.0),
            st("In Review", "started", 2.0),
            st("In Progress", "started", 1.0),
            st("Todo", "unstarted", 0.0),
            st("Backlog", "backlog", 0.0),
            st("Triage", "triage", 0.0),
            st("Weird", "something-new", 0.0),
        ];
        sort_states(&mut states);
        let names: Vec<&str> = states.iter().map(|s| s.name.as_deref().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "Triage",
                "Backlog",
                "Todo",
                "In Progress",
                "In Review",
                "Done",
                "Canceled",
                "Weird"
            ]
        );
    }

    #[test]
    fn missing_type_or_position_sorts_last() {
        let mut states = vec![
            StateDetail {
                name: Some("No position".into()),
                r#type: Some("started".into()),
                ..Default::default()
            },
            StateDetail {
                name: Some("No type".into()),
                ..Default::default()
            },
            st("Zeta", "zzz-new", 0.0),
            st("Alpha", "aaa-new", 1.0),
            st("Doing", "started", 3.0),
        ];
        sort_states(&mut states);
        let names: Vec<&str> = states.iter().map(|s| s.name.as_deref().unwrap()).collect();
        assert_eq!(
            names,
            vec!["Doing", "No position", "No type", "Alpha", "Zeta"]
        );
    }
}

#[cfg(test)]
mod truncation_tests {
    use super::*;

    #[test]
    fn truncation_notes_name_cut_team_lists() {
        let team: TeamDetail = serde_json::from_value(serde_json::json!({
            "key": "ENG",
            "members": { "nodes": [], "pageInfo": { "hasNextPage": true } },
            "states": { "nodes": [], "pageInfo": { "hasNextPage": false } }
        }))
        .unwrap();
        assert_eq!(
            truncation_notes(&team),
            ["Note: showing the first 250 members of ENG."]
        );
        let team: TeamDetail = serde_json::from_value(serde_json::json!({
            "key": "ENG",
            "states": { "nodes": [], "pageInfo": { "hasNextPage": true } }
        }))
        .unwrap();
        assert_eq!(
            truncation_notes(&team),
            ["Note: showing the first 250 workflow states of ENG."]
        );
    }
}
