use anyhow::Context;
use clap::Args;
use lineark_sdk::generated::inputs::{ProjectCreateInput, ProjectFilter, ProjectUpdateInput};
use lineark_sdk::generated::types::{Project, ProjectStatus, Team, User};
use lineark_sdk::{Client, GraphQLFields, MaybeUndefined};
use serde::{Deserialize, Serialize};
use tabled::Tabled;

use super::helpers::{
    ensure_single_stdin, filter, parse_priority, read_text_arg, resolve_archived_project_id,
    resolve_project_id, resolve_project_label_ids, resolve_project_status_id, resolve_team_ids,
    resolve_user_id_or_me, resolve_user_ids_or_me, viewer_id,
};
use crate::output::{self, Format, Nodes};

/// Manage projects.
#[derive(Debug, Args)]
pub struct ProjectsCmd {
    #[command(subcommand)]
    pub action: ProjectsAction,
}

#[derive(Debug, clap::Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum ProjectsAction {
    /// List all projects
    ///
    /// Examples:
    ///   lineark projects list
    ///   lineark projects list --led-by-me
    #[command(verbatim_doc_comment)]
    List {
        /// Show only projects where the authenticated user is the lead.
        #[arg(long, default_value = "false")]
        led_by_me: bool,
    },
    /// Show full details for a single project, including lead, members, status, dates, teams, and description
    ///
    /// Lists (members, teams) show the first 250 entries; a note on stderr says when
    /// there are more.
    ///
    /// Examples:
    ///   lineark projects read "Mobile App UX"
    ///   lineark projects read PROJECT-UUID
    #[command(verbatim_doc_comment)]
    Read {
        /// Project name or UUID.
        id: String,
    },
    /// Create a new project
    ///
    /// Examples:
    ///   lineark projects create "My Project" --team ENG
    ///   lineark projects create "Q4 Initiative" --team ENG,DESIGN --description "Cross-team effort"
    ///   lineark projects create "Alpha" --team ENG --lead me --members anna,rick
    #[command(verbatim_doc_comment)]
    Create {
        /// Project name.
        name: String,
        /// Team(s) to associate with (key, name (or a unique name prefix), or UUID). Required. Comma-separated for multiple.
        #[arg(long, required = true, value_delimiter = ',')]
        team: Vec<String>,
        /// Project description (markdown). Use - to read from stdin.
        #[arg(short = 'd', long)]
        description: Option<String>,
        /// Project lead: user name, display name, UUID, or `me`.
        #[arg(long)]
        lead: Option<String>,
        /// Project members: comma-separated user names, display names, UUIDs, or `me`.
        #[arg(long, value_delimiter = ',')]
        members: Option<Vec<String>>,
        /// Planned start date (YYYY-MM-DD).
        #[arg(long)]
        start_date: Option<String>,
        /// Planned target/completion date (YYYY-MM-DD).
        #[arg(long)]
        target_date: Option<String>,
        /// Priority: 0-4 or none, urgent, high, medium, low.
        #[arg(short = 'p', long, value_parser = parse_priority)]
        priority: Option<i64>,
        /// Markdown content for the project. Use - to read from stdin.
        #[arg(long)]
        content: Option<String>,
        /// Project icon: an emoji shortcode like ":repeat:" (NOT raw unicode 🔁) or a Linear named icon like "Computer". Linear's API rejects raw unicode emoji.
        #[arg(long)]
        icon: Option<String>,
        /// Project color (hex color code).
        #[arg(long)]
        color: Option<String>,
    },
    /// Update an existing project. Returns the updated project
    ///
    /// Examples:
    ///   lineark projects update "Mobile App UX" --description "Updated scope"
    ///   lineark projects update PROJECT-UUID --lead me --priority high
    ///   lineark projects update "Alpha" --status "In Progress" --target-date 2026-06-01
    ///   lineark projects update "Alpha" --clear-lead --clear-target-date
    ///
    /// Backups: before replacing the description or content, lineark saves the current text to
    /// ~/.local/state/lineark/backups/project/PROJECT-UUID/UTC-TIME.md (content goes to
    /// .../backups/project-content/...) (or under
    /// $XDG_STATE_HOME / $LINEARK_BACKUP_DIR; newest 50 kept, files are private)
    /// and prints the path as "backup". LINEARK_NO_BACKUP=1 turns this off.
    /// Restore: lineark projects update PROJECT-UUID --description - < BACKUP-FILE
    /// (content backups are printed as "contentBackup"; restore them with --content -)
    #[command(verbatim_doc_comment)]
    Update {
        /// Project name or UUID.
        id: String,
        /// New project name.
        #[arg(long)]
        name: Option<String>,
        /// Project description (markdown). Use - to read from stdin.
        #[arg(short = 'd', long)]
        description: Option<String>,
        /// Markdown content for the project. Use - to read from stdin.
        #[arg(long)]
        content: Option<String>,
        /// Project lead: user name, display name, UUID, or `me`.
        #[arg(long)]
        lead: Option<String>,
        /// Remove the project lead.
        #[arg(long, default_value = "false", conflicts_with = "lead")]
        clear_lead: bool,
        /// Project members: comma-separated user names, display names, UUIDs, or `me`. Replaces the existing set.
        #[arg(long, value_delimiter = ',')]
        members: Option<Vec<String>>,
        /// Team(s) to associate with (key, name (or a unique name prefix), or UUID). Comma-separated. Replaces the existing set.
        #[arg(long, value_delimiter = ',')]
        team: Option<Vec<String>>,
        /// Planned start date (YYYY-MM-DD).
        #[arg(long)]
        start_date: Option<String>,
        /// Remove the planned start date.
        #[arg(long, default_value = "false", conflicts_with = "start_date")]
        clear_start_date: bool,
        /// Planned target/completion date (YYYY-MM-DD).
        #[arg(long)]
        target_date: Option<String>,
        /// Remove the planned target date.
        #[arg(long, default_value = "false", conflicts_with = "target_date")]
        clear_target_date: bool,
        /// Priority: 0-4 or none, urgent, high, medium, low.
        #[arg(short = 'p', long, value_parser = parse_priority)]
        priority: Option<i64>,
        /// Project status name or UUID.
        #[arg(long)]
        status: Option<String>,
        /// Project icon: an emoji shortcode like ":repeat:" (NOT raw unicode 🔁) or a Linear named icon like "Computer". Linear's API rejects raw unicode emoji.
        #[arg(long)]
        icon: Option<String>,
        /// Project color (hex color code).
        #[arg(long)]
        color: Option<String>,
        /// Comma-separated project label names or UUIDs. Replaces the existing set.
        #[arg(long, value_delimiter = ',')]
        labels: Option<Vec<String>>,
    },
    /// Delete a project. This is also how you archive one: it goes to the trash and `projects unarchive` brings it back
    ///
    /// Linear moves a deleted project to the trash, which archives it. It can be
    /// unarchived while it is still in the trash. To mark a project finished but keep it
    /// visible, use `projects update --status "Completed"` (or "Canceled") instead.
    ///
    /// Examples:
    ///   lineark projects delete "Mobile App UX"
    ///   lineark projects delete PROJECT-UUID
    #[command(verbatim_doc_comment)]
    Delete {
        /// Project name or UUID.
        id: String,
    },
    /// Unarchive a deleted (trashed) or archived project, bringing it back
    ///
    /// Names match only deleted or archived projects, so an active project with
    /// the same name is not a conflict.
    ///
    /// Examples:
    ///   lineark projects unarchive "Mobile App UX"
    ///   lineark projects unarchive PROJECT-UUID
    #[command(verbatim_doc_comment)]
    Unarchive {
        /// Project name or UUID.
        id: String,
    },
}

// ── List row ─────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Tabled)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub slug_id: String,
    pub lead: String,
}

/// Lean type for `projects list` — includes nested lead for the lead column.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
struct ProjectListRef {
    id: Option<String>,
    name: Option<String>,
    slug_id: Option<String>,
    #[graphql(nested)]
    lead: Option<LeadRef>,
}

// ── Read detail ──────────────────────────────────────────────────────────

/// Full project detail for `projects read`.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
struct ProjectDetail {
    id: Option<String>,
    name: Option<String>,
    slug_id: Option<String>,
    description: Option<String>,
    priority: Option<i64>,
    start_date: Option<chrono::NaiveDate>,
    target_date: Option<chrono::NaiveDate>,
    url: Option<String>,
    #[graphql(nested)]
    status: Option<StatusRef>,
    #[graphql(nested)]
    lead: Option<LeadRef>,
    #[graphql(nested, args(first = 250))]
    members: Option<Nodes<MemberRef>>,
    #[graphql(nested, args(first = 250))]
    teams: Option<Nodes<TeamRef>>,
}

/// Stderr notes for the lists of `project` that have more entries than were read.
fn truncation_notes(project: &ProjectDetail) -> Vec<String> {
    let entity = project
        .name
        .as_deref()
        .or(project.id.as_deref())
        .unwrap_or("the project");
    output::truncation_notes(
        entity,
        &[
            ("members", output::is_cut(&project.members)),
            ("teams", output::is_cut(&project.teams)),
        ],
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectStatus)]
#[serde(rename_all = "camelCase", default)]
struct StatusRef {
    name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct LeadRef {
    id: Option<String>,
    name: Option<String>,
    display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
struct MemberRef {
    id: Option<String>,
    name: Option<String>,
    display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase", default)]
struct TeamRef {
    key: Option<String>,
    name: Option<String>,
}

// ── Mutation result ──────────────────────────────────────────────────────

/// Lean result type for project mutations.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
struct ProjectRef {
    id: Option<String>,
    name: Option<String>,
    slug_id: Option<String>,
}

/// Result of `projects delete` / `projects unarchive`: shows whether the project
/// is now archived and trashed.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
struct ProjectLifecycleRef {
    id: Option<String>,
    name: Option<String>,
    slug_id: Option<String>,
    archived_at: Option<String>,
    trashed: Option<bool>,
}

/// A project's current description and content, read right before an update
/// replaces them.
#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
struct ProjectText {
    description: Option<String>,
    content: Option<String>,
}

// ── Command dispatch ────────────────────────────────────────────────────

pub async fn run(cmd: ProjectsCmd, client: &Client, format: Format) -> anyhow::Result<()> {
    match cmd.action {
        ProjectsAction::List { led_by_me } => {
            let mut builder = client.projects::<ProjectListRef>().first(250);

            if led_by_me {
                let viewer_id = viewer_id(client).await?;
                let filter: ProjectFilter =
                    filter(serde_json::json!({ "lead": { "id": { "eq": viewer_id } } }))?;
                builder = builder.filter(filter);
            }

            let conn = builder.send().await.map_err(anyhow::Error::from)?;

            let rows: Vec<ProjectRow> = conn
                .nodes
                .iter()
                .map(|p| ProjectRow {
                    id: p.id.clone().unwrap_or_default(),
                    name: p.name.clone().unwrap_or_default(),
                    slug_id: p.slug_id.clone().unwrap_or_default(),
                    lead: p
                        .lead
                        .as_ref()
                        .and_then(|l| l.display_name.clone().or_else(|| l.name.clone()))
                        .unwrap_or_default(),
                })
                .collect();

            output::print_table(&rows, format);
        }
        ProjectsAction::Read { id } => {
            let project_id = resolve_project_id(client, &id).await?;
            let project = client
                .project::<ProjectDetail>(project_id)
                .await
                .map_err(anyhow::Error::from)?;
            output::print_one(&project, format);
            for note in truncation_notes(&project) {
                eprintln!("{note}");
            }
        }
        ProjectsAction::Create {
            name,
            team,
            description,
            lead,
            members,
            start_date,
            target_date,
            priority,
            content,
            icon,
            color,
        } => {
            ensure_single_stdin(&[description.as_deref(), content.as_deref()])?;
            let description = read_text_arg(description)?;
            let content = read_text_arg(content)?;
            let team_ids = resolve_team_ids(client, &team).await?;

            let lead_id = match lead {
                Some(ref l) => Some(resolve_user_id_or_me(client, l).await?),
                None => None,
            };

            let member_ids = match members {
                Some(ref m) => Some(resolve_user_ids_or_me(client, m).await?),
                None => None,
            };

            let start_date = start_date
                .map(|d| d.parse::<chrono::NaiveDate>())
                .transpose()
                .map_err(|e| anyhow::anyhow!("Invalid start-date (expected YYYY-MM-DD): {}", e))?;

            let target_date = target_date
                .map(|d| d.parse::<chrono::NaiveDate>())
                .transpose()
                .map_err(|e| anyhow::anyhow!("Invalid target-date (expected YYYY-MM-DD): {}", e))?;

            let input = ProjectCreateInput {
                name,
                team_ids,
                description: description.into(),
                lead_id: lead_id.into(),
                member_ids: member_ids.into(),
                start_date: start_date.into(),
                target_date: target_date.into(),
                priority: priority.into(),
                content: content.into(),
                icon: icon.into(),
                color: color.into(),
                ..Default::default()
            };

            let project = client
                .project_create::<ProjectRef>(input)
                .send()
                .await
                .map_err(anyhow::Error::from)?;

            output::print_one(&project, format);
        }
        ProjectsAction::Update {
            id,
            name,
            description,
            content,
            lead,
            clear_lead,
            members,
            team,
            start_date,
            clear_start_date,
            target_date,
            clear_target_date,
            priority,
            status,
            icon,
            color,
            labels,
        } => {
            ensure_single_stdin(&[description.as_deref(), content.as_deref()])?;
            let description = read_text_arg(description)?;
            let content = read_text_arg(content)?;
            if name.is_none()
                && description.is_none()
                && content.is_none()
                && lead.is_none()
                && !clear_lead
                && members.is_none()
                && team.is_none()
                && start_date.is_none()
                && !clear_start_date
                && target_date.is_none()
                && !clear_target_date
                && priority.is_none()
                && status.is_none()
                && icon.is_none()
                && color.is_none()
                && labels.is_none()
            {
                return Err(anyhow::anyhow!(
                    "No update fields provided. Use --name, --description, --content, --lead, --members, --team, --start-date, --target-date, --priority, --status, --icon, --color, or --labels to specify changes."
                ));
            }

            let project_id = resolve_project_id(client, &id).await?;

            let lead_id = match lead {
                Some(ref l) => Some(resolve_user_id_or_me(client, l).await?),
                None => None,
            };

            let member_ids = match members {
                Some(ref m) => Some(resolve_user_ids_or_me(client, m).await?),
                None => None,
            };

            let team_ids = match team {
                Some(ref t) => Some(resolve_team_ids(client, t).await?),
                None => None,
            };

            let status_id = match status {
                Some(ref s) => Some(resolve_project_status_id(client, s).await?),
                None => None,
            };

            let label_ids = match labels {
                Some(ref l) => Some(resolve_project_label_ids(client, l).await?),
                None => None,
            };

            let start_date = start_date
                .map(|d| d.parse::<chrono::NaiveDate>())
                .transpose()
                .map_err(|e| anyhow::anyhow!("Invalid start-date (expected YYYY-MM-DD): {}", e))?;

            let target_date = target_date
                .map(|d| d.parse::<chrono::NaiveDate>())
                .transpose()
                .map_err(|e| anyhow::anyhow!("Invalid target-date (expected YYYY-MM-DD): {}", e))?;

            let lead_id = if clear_lead {
                MaybeUndefined::Null
            } else {
                lead_id.into()
            };
            let start_date = if clear_start_date {
                MaybeUndefined::Null
            } else {
                start_date.into()
            };
            let target_date = if clear_target_date {
                MaybeUndefined::Null
            } else {
                target_date.into()
            };

            let (backup, content_backup) =
                if (description.is_some() || content.is_some()) && !crate::backup::disabled() {
                    let current = client
                        .project::<ProjectText>(project_id.clone())
                        .await
                        .context("Could not read the current text to back it up")?;
                    let save = |kind: &str, set: bool, text: &Option<String>| {
                        if set {
                            crate::backup::save(kind, &project_id, text.as_deref().unwrap_or(""))
                        } else {
                            Ok(None)
                        }
                    };
                    (
                        save("project", description.is_some(), &current.description)?,
                        save("project-content", content.is_some(), &current.content)?,
                    )
                } else {
                    (None, None)
                };

            let input = ProjectUpdateInput {
                name: name.into(),
                description: description.into(),
                content: content.into(),
                lead_id,
                member_ids: member_ids.into(),
                team_ids: team_ids.into(),
                start_date,
                target_date,
                priority: priority.into(),
                status_id: status_id.into(),
                icon: icon.into(),
                color: color.into(),
                label_ids: label_ids.into(),
                ..Default::default()
            };

            let project = client
                .project_update::<ProjectRef>(input, project_id)
                .await
                .map_err(anyhow::Error::from)?;

            output::print_one_with_backups(
                &project,
                &[("backup", backup), ("contentBackup", content_backup)],
                format,
            );
        }
        ProjectsAction::Delete { id } => {
            let project_id = resolve_project_id(client, &id).await?;
            // Linear may return no entity after a delete; the delete still succeeded.
            let project = client
                .project_delete::<Option<ProjectLifecycleRef>>(project_id.clone())
                .await
                .map_err(anyhow::Error::from)?;
            print_lifecycle_result(project, project_id, format);
        }
        ProjectsAction::Unarchive { id } => {
            let project_id = resolve_archived_project_id(client, &id).await?;
            let project = client
                .project_unarchive::<Option<ProjectLifecycleRef>>(project_id.clone())
                .await
                .map_err(anyhow::Error::from)?;
            print_lifecycle_result(project, project_id, format);
        }
    }
    Ok(())
}

/// Prints the project a delete or unarchive returned. When Linear returns no
/// project (its payload allows that), prints only the id the mutation acted on.
fn print_lifecycle_result(project: Option<ProjectLifecycleRef>, id: String, format: Format) {
    match project {
        Some(p) => output::print_one(&p, format),
        None => output::print_one(&serde_json::json!({ "id": id }), format),
    }
}

#[cfg(test)]
mod truncation_tests {
    use super::*;

    #[test]
    fn truncation_notes_name_cut_project_lists() {
        let project: ProjectDetail = serde_json::from_value(serde_json::json!({
            "name": "Mobile App",
            "members": { "nodes": [], "pageInfo": { "hasNextPage": false } },
            "teams": { "nodes": [], "pageInfo": { "hasNextPage": true } }
        }))
        .unwrap();
        assert_eq!(
            truncation_notes(&project),
            ["Note: showing the first 250 teams of Mobile App."]
        );
        let project: ProjectDetail = serde_json::from_value(serde_json::json!({
            "name": "Mobile App",
            "members": { "nodes": [] }
        }))
        .unwrap();
        assert!(truncation_notes(&project).is_empty());
    }
}
