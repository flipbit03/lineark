use anyhow::Context;
use lineark_sdk::generated::types::{
    Cycle, Issue, IssueLabel, Project, ProjectLabel, ProjectStatus, Team, User, WorkflowState,
};
use lineark_sdk::{Client, GraphQLFields, LinearError};
use serde::{Deserialize, Serialize};

/// Build a filter (or any input) from JSON strictly: a key the type doesn't
/// know, at any depth, is an error. `serde_json::from_value` would drop it and
/// return a smaller filter, which matches more (an empty filter matches every
/// issue). The JSON is the CLI's own, so a failure is an internal error (exit 1).
/// The `cli_filters_are_built_strictly` offline test keeps `serde_json::from_value`
/// out of non-test code.
pub fn filter<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> anyhow::Result<T> {
    lineark_sdk::strict::from_value(value)
        .map_err(|e| anyhow::anyhow!("internal error: invalid filter: {e}"))
}

// ── Lean lookup types ───────────────────────────────────────────────────────
//
// Name resolution prints nothing, so it selects only the fields it reads. A full
// generated type (e.g. `Team`) selects every scalar field, so a field Linear removes
// would break every command that resolves a name. The `no_full_types_outside_display`
// offline test enforces this.

#[derive(Debug, Clone, Serialize, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase", default)]
pub struct TeamRef {
    pub id: Option<String>,
    pub name: Option<String>,
    pub key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectRef {
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = Cycle)]
#[serde(rename_all = "camelCase", default)]
pub struct CycleRef {
    pub id: Option<String>,
    pub name: Option<String>,
    pub number: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = WorkflowState)]
#[serde(rename_all = "camelCase", default)]
pub struct StateRef {
    pub id: Option<String>,
    pub name: Option<String>,
}

/// An issue's UUID and current identifier, for resolving an identifier argument.
#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase", default)]
pub struct IssueKeyRef {
    pub id: Option<String>,
    pub identifier: Option<String>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase", default)]
pub struct UserLookup {
    pub id: Option<String>,
    pub name: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = IssueLabel)]
#[serde(rename_all = "camelCase", default)]
pub struct IssueLabelLookup {
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectStatus)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectStatusLookup {
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectLabel)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectLabelLookup {
    pub id: Option<String>,
    pub name: Option<String>,
}

/// The authenticated user's UUID (for `me` and `--mine`-style filters).
pub async fn viewer_id(client: &Client) -> anyhow::Result<String> {
    client
        .whoami::<UserLookup>()
        .await
        .map_err(anyhow::Error::from)?
        .id
        .ok_or_else(|| anyhow::anyhow!("Could not determine authenticated user ID"))
}

/// Resolve a team key or name (e.g., "ENG" or "Engineering"), or a unique prefix of
/// a name (e.g. "Platform" for "Platform/Infra"), to a team UUID. A UUID is
/// returned as-is.
pub async fn resolve_team_id(client: &Client, team_key: &str) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(team_key).is_ok() {
        return Ok(team_key.to_string());
    }
    let conn = client
        .teams::<TeamRef>()
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    pick_team(&conn.nodes, team_key)
}

/// Resolve multiple team keys, names, or UUIDs to team UUIDs.
/// Each item follows the same rules as `resolve_team_id`.
pub async fn resolve_team_ids(
    client: &Client,
    team_keys: &[String],
) -> anyhow::Result<Vec<String>> {
    // Fast path: all items are already UUIDs.
    if team_keys.iter().all(|k| uuid::Uuid::parse_str(k).is_ok()) {
        return Ok(team_keys.to_vec());
    }
    // Fetch teams once.
    let conn = client
        .teams::<TeamRef>()
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    team_keys
        .iter()
        .map(|key| {
            if uuid::Uuid::parse_str(key).is_ok() {
                Ok(key.clone())
            } else {
                pick_team(&conn.nodes, key)
            }
        })
        .collect()
}

/// Resolve an issue identifier (e.g., ENG-123) to a UUID, with one exact lookup
/// (`issue(id:)`, archived issues included; see [`lookup_issue`]). A UUID is returned
/// as-is, without a request.
pub async fn resolve_issue_id(client: &Client, identifier: &str) -> anyhow::Result<String> {
    let identifier = identifier.trim();
    ensure_single_id(identifier)?;
    if uuid::Uuid::parse_str(identifier).is_ok() {
        return Ok(identifier.to_string());
    }
    lookup_issue::<IssueKeyRef>(client, identifier)
        .await?
        .id
        .ok_or_else(|| anyhow::anyhow!("Linear returned issue '{identifier}' without an id"))
}

/// A lean issue type that carries the issue's current identifier, so a lookup can say
/// when the issue moved between teams.
pub trait IssueIdentifier {
    fn current_identifier(&self) -> Option<&str>;
}

impl IssueIdentifier for IssueKeyRef {
    fn current_identifier(&self) -> Option<&str> {
        self.identifier.as_deref()
    }
}

/// The issue `input` names (a UUID or an identifier such as ENG-123, any case), read
/// as `T` with `issue(id:)`: an exact lookup that includes archived issues and isn't
/// subject to `searchIssues`' rate limit. An identifier is sent uppercased (team keys
/// are), so `eng-12` works; messages keep the user's spelling. When the issue answers
/// with another identifier, [`note_if_moved`] says so on stderr. Errors: see
/// [`issue_lookup_error`].
///
/// `T` is any lean type over `Issue` (the bound names it through [`IssueKeyRef`], so
/// the `no_full_types_outside_display` guard doesn't count a bound as a selection).
pub async fn lookup_issue<T>(client: &Client, input: &str) -> anyhow::Result<T>
where
    T: serde::de::DeserializeOwned
        + GraphQLFields<FullType = <IssueKeyRef as GraphQLFields>::FullType>
        + IssueIdentifier,
{
    let input = input.trim();
    ensure_single_id(input)?;
    let is_uuid = uuid::Uuid::parse_str(input).is_ok();
    let id = if is_uuid {
        input.to_string()
    } else {
        input.to_uppercase()
    };
    let issue = client
        .issue::<T>(id)
        .await
        .map_err(|e| issue_lookup_error(e, input, is_uuid))?;
    note_if_moved(input, issue.current_identifier());
    Ok(issue)
}

/// The error for a failed `issue(id: input)`. `Issue '<input>' not found` (exit 5)
/// when Linear says the issue itself doesn't exist (not found at path `issue` or with
/// no path, or HTTP 404), or, for an identifier, refuses the `id` argument
/// (`INPUT_ERROR`: a malformed identifier such as `ENG-12x` names no issue either).
/// Anything else keeps its class: a not-found error nested in the selection,
/// validation, authentication, forbidden, rate limit, network.
fn issue_lookup_error(e: LinearError, input: &str, is_uuid: bool) -> anyhow::Error {
    let errors = e.graphql_errors();
    let about_the_issue = errors.iter().all(|g| {
        g.path
            .as_deref()
            .is_none_or(|p| p.is_empty() || p == [serde_json::json!("issue")])
    });
    let refused = match &e {
        LinearError::GraphQL { .. } => {
            e.is_not_found() || (!is_uuid && errors.iter().any(|g| g.code() == Some("INPUT_ERROR")))
        }
        LinearError::HttpError { .. } => e.is_not_found(),
        _ => false,
    };
    if refused && about_the_issue {
        crate::exit::not_found(format!("Issue '{input}' not found"))
    } else {
        anyhow::Error::from(e)
    }
}

/// Identifiers already noted as moved in this process, so a command says it once
/// per identifier.
static NOTED_MOVES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// When `input` is an identifier (not a UUID) and Linear answered with another one
/// (`current`, compared case-insensitively), the issue moved between teams: say so on
/// stderr, once per identifier. Returns the note it printed.
pub fn note_if_moved(input: &str, current: Option<&str>) -> Option<String> {
    let input = input.trim();
    let current = current?;
    if uuid::Uuid::parse_str(input).is_ok() || input.eq_ignore_ascii_case(current) {
        return None;
    }
    let key = input.to_ascii_uppercase();
    let mut noted = NOTED_MOVES.lock().unwrap_or_else(|p| p.into_inner());
    if noted.contains(&key) {
        return None;
    }
    noted.push(key);
    let note = format!("Note: {input} is now {current} (moved between teams).");
    eprintln!("{note}");
    Some(note)
}

#[cfg(test)]
mod issue_lookup_tests {
    use super::*;

    #[test]
    fn note_if_moved_prints_only_on_change() {
        // Same identifier, another case: no note.
        assert_eq!(note_if_moved("eng-12", Some("ENG-12")), None);
        assert_eq!(note_if_moved(" ENG-12 ", Some("ENG-12")), None);
        // A UUID input never gets a note.
        assert_eq!(
            note_if_moved("0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40", Some("ENG-12")),
            None
        );
        // No identifier in the answer: nothing to compare.
        assert_eq!(note_if_moved("MOV-1", None), None);
        // Another identifier: the note, once per identifier.
        assert_eq!(
            note_if_moved("MOV-12", Some("OPS-4")).as_deref(),
            Some("Note: MOV-12 is now OPS-4 (moved between teams).")
        );
        assert_eq!(note_if_moved("mov-12", Some("OPS-4")), None);
    }

    /// A real `LinearError` from a mock Linear answering `issue(id:)` with `response`.
    async fn lookup_error(response: wiremock::ResponseTemplate) -> anyhow::Error {
        lookup_error_for("ENG-999", response).await
    }

    async fn lookup_error_for(input: &str, response: wiremock::ResponseTemplate) -> anyhow::Error {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(response)
            .mount(&server)
            .await;
        let client = Client::from_token("test-token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap()
            .with_max_retries(0);
        lookup_issue::<IssueKeyRef>(&client, input)
            .await
            .unwrap_err()
    }

    /// A GraphQL error response: `code`, `message`, and `path` when given.
    fn gql_error(code: &str, message: &str, path: Option<&[&str]>) -> wiremock::ResponseTemplate {
        let mut error = serde_json::json!({ "message": message, "extensions": { "code": code } });
        if let Some(path) = path {
            error["path"] = serde_json::json!(path);
        }
        wiremock::ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "data": null, "errors": [error] }))
    }

    #[tokio::test]
    async fn malformed_identifier_maps_to_issue_not_found() {
        // An identifier Linear refuses as an argument names no issue: exit 5.
        let e = lookup_error_for(
            " eng-12x ",
            gql_error("INPUT_ERROR", "Argument Validation Error", Some(&["issue"])),
        )
        .await;
        assert!(e.is::<crate::exit::NotFound>(), "{e:?}");
        assert_eq!(e.to_string(), "Issue 'eng-12x' not found");

        // A UUID's INPUT_ERROR that isn't "not found" keeps its class (7).
        let e = lookup_error_for(
            "0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40",
            gql_error("INPUT_ERROR", "Argument Validation Error", Some(&["issue"])),
        )
        .await;
        assert!(e.downcast_ref::<LinearError>().is_some(), "{e:?}");
        assert_eq!(crate::exit::exit_code(&e), crate::exit::EXIT_INVALID_INPUT);

        // An invalid document isn't about the issue: it keeps its class (7).
        let e = lookup_error(gql_error(
            "GRAPHQL_VALIDATION_FAILED",
            "Cannot query field \"nope\" on type \"Issue\".",
            None,
        ))
        .await;
        assert!(e.downcast_ref::<LinearError>().is_some(), "{e:?}");
        assert_eq!(crate::exit::exit_code(&e), crate::exit::EXIT_INVALID_INPUT);
    }

    #[tokio::test]
    async fn nested_not_found_passes_through() {
        // Not found inside the selection (e.g. a deleted project) isn't the issue.
        let e = lookup_error(gql_error(
            "INPUT_ERROR",
            "Entity not found: Project",
            Some(&["issue", "project"]),
        ))
        .await;
        assert!(e.downcast_ref::<LinearError>().is_some(), "{e:?}");
        assert!(e.to_string().contains("Entity not found: Project"), "{e}");
        // At path `issue`, it is the issue.
        let e = lookup_error(gql_error(
            "INPUT_ERROR",
            "Entity not found: Issue",
            Some(&["issue"]),
        ))
        .await;
        assert!(e.is::<crate::exit::NotFound>(), "{e:?}");
    }

    #[tokio::test]
    async fn not_found_maps_to_issue_not_found() {
        let not_found = lookup_error(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "data": null,
                "errors": [{
                    "message": "Entity not found: Issue",
                    "extensions": { "code": "INPUT_ERROR" }
                }]
            }),
        ))
        .await;
        assert!(not_found.is::<crate::exit::NotFound>(), "{not_found:?}");
        assert_eq!(not_found.to_string(), "Issue 'ENG-999' not found");
        assert_eq!(
            crate::exit::exit_code(&not_found),
            crate::exit::EXIT_NOT_FOUND
        );

        let auth = lookup_error(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "data": null,
                "errors": [{
                    "message": "Authentication required",
                    "extensions": { "code": "AUTHENTICATION_ERROR" }
                }]
            }),
        ))
        .await;
        assert!(
            matches!(
                auth.downcast_ref::<LinearError>(),
                Some(LinearError::Authentication { .. })
            ),
            "{auth:?}"
        );
        assert_eq!(crate::exit::exit_code(&auth), crate::exit::EXIT_AUTH);
    }
}

/// Resolve a user name, display name, UUID, or the special alias `me` to a user UUID.
/// `me` (case-insensitive) resolves to the authenticated user via `whoami`.
/// For all other values, delegates to [`resolve_user_id`].
pub async fn resolve_user_id_or_me(client: &Client, name_or_id: &str) -> anyhow::Result<String> {
    if name_or_id.eq_ignore_ascii_case("me") {
        let viewer = client
            .whoami::<UserLookup>()
            .await
            .context("Failed to resolve 'me'")?;
        return viewer
            .id
            .ok_or_else(|| anyhow::anyhow!("Could not determine authenticated user ID"));
    }
    resolve_user_id(client, name_or_id).await
}

/// Resolve multiple user names, display names, UUIDs, or `me` aliases to user UUIDs.
/// Fetches `whoami` at most once even if `me` appears multiple times.
pub async fn resolve_user_ids_or_me(
    client: &Client,
    names_or_ids: &[String],
) -> anyhow::Result<Vec<String>> {
    // Check if any item is "me" — resolve once.
    let has_me = names_or_ids.iter().any(|s| s.eq_ignore_ascii_case("me"));
    let me_id = if has_me {
        let viewer = client
            .whoami::<UserLookup>()
            .await
            .context("Failed to resolve 'me'")?;
        Some(
            viewer
                .id
                .ok_or_else(|| anyhow::anyhow!("Could not determine authenticated user ID"))?,
        )
    } else {
        None
    };

    let mut resolved = Vec::with_capacity(names_or_ids.len());
    for item in names_or_ids {
        if item.eq_ignore_ascii_case("me") {
            resolved.push(me_id.clone().unwrap());
        } else {
            resolved.push(resolve_user_id(client, item).await?);
        }
    }
    Ok(resolved)
}

/// Resolve a user name, display name, or UUID to a user UUID.
/// If the input already looks like a UUID, return it as-is.
/// Matches case-insensitively on `name` or `display_name`.
pub async fn resolve_user_id(client: &Client, name_or_id: &str) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(name_or_id).is_ok() {
        return Ok(name_or_id.to_string());
    }
    let conn = client
        .users::<UserLookup>()
        .last(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;

    let matches: Vec<&UserLookup> = conn
        .nodes
        .iter()
        .filter(|u| {
            u.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(name_or_id))
                || u.display_name
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(name_or_id))
        })
        .collect();

    match matches.len() {
        0 => Err(crate::exit::not_found(format!(
            "User '{}' not found",
            name_or_id
        ))),
        1 => Ok(matches[0].id.clone().unwrap_or_default()),
        _ => {
            let names: Vec<String> = matches
                .iter()
                .map(|u| {
                    let name = u.name.as_deref().unwrap_or("?");
                    let display = u.display_name.as_deref().unwrap_or("?");
                    format!("{} ({})", name, display)
                })
                .collect();
            Err(anyhow::anyhow!(
                "Ambiguous user '{}'. Matches: {}",
                name_or_id,
                names.join(", ")
            ))
        }
    }
}

/// Resolve label names or UUIDs to a vec of label UUIDs.
/// For each item: if UUID, keep as-is. Otherwise fetch labels (optionally filtered by team)
/// and match case-insensitively on `name`.
pub async fn resolve_label_ids(
    client: &Client,
    names_or_ids: &[String],
    team_id: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    // Check if all items are already UUIDs — skip the API call.
    let all_uuids = names_or_ids
        .iter()
        .all(|s| uuid::Uuid::parse_str(s).is_ok());
    if all_uuids {
        return Ok(names_or_ids.to_vec());
    }

    // Fetch labels. When a team is provided, fetch both team-scoped and
    // workspace-wide labels so that workspace labels can be used on any team's issues.
    let mut all_labels: Vec<IssueLabelLookup> = Vec::new();

    if let Some(tid) = team_id {
        // Team-scoped labels first.
        let team_filter: lineark_sdk::generated::inputs::IssueLabelFilter =
            filter(serde_json::json!({ "team": { "id": { "eq": tid } } }))?;
        let conn = client
            .issue_labels::<IssueLabelLookup>()
            .first(250)
            .filter(team_filter)
            .send()
            .await
            .map_err(anyhow::Error::from)?;
        all_labels.extend(conn.nodes);

        // Workspace-wide labels (no team).
        let ws_filter: lineark_sdk::generated::inputs::IssueLabelFilter =
            filter(serde_json::json!({ "team": { "null": true } }))?;
        let ws_conn = client
            .issue_labels::<IssueLabelLookup>()
            .first(250)
            .filter(ws_filter)
            .send()
            .await
            .map_err(anyhow::Error::from)?;
        all_labels.extend(ws_conn.nodes);
    } else {
        let conn = client
            .issue_labels::<IssueLabelLookup>()
            .first(250)
            .send()
            .await
            .map_err(anyhow::Error::from)?;
        all_labels = conn.nodes;
    }

    let mut resolved = Vec::with_capacity(names_or_ids.len());
    for item in names_or_ids {
        if uuid::Uuid::parse_str(item).is_ok() {
            resolved.push(item.clone());
        } else {
            let found = all_labels.iter().find(|l| {
                l.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(item))
            });
            match found {
                Some(label) => resolved.push(label.id.clone().unwrap_or_default()),
                None => {
                    let available: Vec<String> =
                        all_labels.iter().filter_map(|l| l.name.clone()).collect();
                    return Err(crate::exit::not_found(format!(
                        "Label '{}' not found. Available: {}",
                        item,
                        available.join(", ")
                    )));
                }
            }
        }
    }
    Ok(resolved)
}

/// Resolve a project name or UUID to a project UUID.
/// If the input already looks like a UUID, return it as-is.
pub async fn resolve_project_id(client: &Client, name_or_id: &str) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(name_or_id).is_ok() {
        return Ok(name_or_id.to_string());
    }
    let conn = client
        .projects::<ProjectRef>()
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;

    let matches: Vec<&ProjectRef> = conn
        .nodes
        .iter()
        .filter(|p| {
            p.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(name_or_id))
        })
        .collect();

    match matches.len() {
        0 => {
            let available: Vec<String> = conn.nodes.iter().filter_map(|p| p.name.clone()).collect();
            Err(crate::exit::not_found(format!(
                "Project '{}' not found. Available: {}",
                name_or_id,
                available.join(", ")
            )))
        }
        1 => Ok(matches[0].id.clone().unwrap_or_default()),
        _ => {
            let names: Vec<String> = matches.iter().filter_map(|p| p.name.clone()).collect();
            Err(anyhow::anyhow!(
                "Ambiguous project '{}'. Matches: {}",
                name_or_id,
                names.join(", ")
            ))
        }
    }
}

/// Project name lookup that also sees archived and trashed projects.
#[derive(Debug, Clone, Deserialize, Default, GraphQLFields)]
#[graphql(full_type = Project)]
#[serde(rename_all = "camelCase", default)]
struct ArchivedProjectLookup {
    id: Option<String>,
    name: Option<String>,
    archived_at: Option<String>,
}

/// Resolve the name or UUID of a deleted (trashed) or archived project to its UUID.
/// Linear matches the name (ignoring case), so the lookup works however many
/// projects the workspace has. Only archived projects count, so an active
/// project with the same name doesn't make the lookup ambiguous.
pub async fn resolve_archived_project_id(
    client: &Client,
    name_or_id: &str,
) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(name_or_id).is_ok() {
        return Ok(name_or_id.to_string());
    }
    let filter: lineark_sdk::generated::inputs::ProjectFilter =
        filter(serde_json::json!({ "name": { "eqIgnoreCase": name_or_id } }))?;
    let conn = client
        .projects::<ArchivedProjectLookup>()
        .filter(filter)
        .first(50)
        .include_archived(true)
        .send()
        .await
        .map_err(anyhow::Error::from)?;

    let matches: Vec<String> = conn
        .nodes
        .iter()
        .filter(|p| p.archived_at.is_some())
        .filter_map(|p| p.id.clone())
        .collect();

    match matches.as_slice() {
        [] => Err(crate::exit::not_found(format!(
            "No deleted or archived project named '{}'. Projects stay in the trash only for a limited time; a UUID also works.",
            name_or_id
        ))),
        [id] => Ok(id.clone()),
        ids => Err(anyhow::anyhow!(
            "Several deleted or archived projects are named '{}'; pass a UUID instead: {}",
            name_or_id,
            ids.join(", ")
        )),
    }
}

/// Resolve a cycle name, number, or UUID to a cycle UUID.
/// If the input already looks like a UUID, return it as-is.
/// Matches case-insensitively on `name`, or parses as a number to match on `number`.
pub async fn resolve_cycle_id(
    client: &Client,
    name_or_id: &str,
    team_id: &str,
) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(name_or_id).is_ok() {
        return Ok(name_or_id.to_string());
    }

    let filter: lineark_sdk::generated::inputs::CycleFilter =
        filter(serde_json::json!({ "team": { "id": { "eq": team_id } } }))?;

    let conn = client
        .cycles::<CycleRef>()
        .filter(filter)
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;

    // Try matching by number first (e.g. "3" → cycle number 3).
    if let Ok(num) = name_or_id.parse::<f64>() {
        if let Some(cycle) = conn.nodes.iter().find(|c| c.number == Some(num)) {
            return Ok(cycle.id.clone().unwrap_or_default());
        }
    }

    // Try matching by name (case-insensitive).
    if let Some(cycle) = conn.nodes.iter().find(|c| {
        c.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(name_or_id))
    }) {
        return Ok(cycle.id.clone().unwrap_or_default());
    }

    let available: Vec<String> = conn
        .nodes
        .iter()
        .map(|c| {
            let num = c
                .number
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".into());
            let name = c.name.as_deref().unwrap_or("(unnamed)");
            format!("#{} {}", num, name)
        })
        .collect();
    Err(crate::exit::not_found(format!(
        "Cycle '{}' not found. Available: {}",
        name_or_id,
        available.join(", ")
    )))
}

/// Resolve a project status name or UUID to a status UUID.
/// If the input already looks like a UUID, return it as-is.
/// Matches case-insensitively on `name`.
pub async fn resolve_project_status_id(
    client: &Client,
    name_or_id: &str,
) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(name_or_id).is_ok() {
        return Ok(name_or_id.to_string());
    }
    let conn = client
        .project_statuses::<ProjectStatusLookup>()
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;

    let matches: Vec<&ProjectStatusLookup> = conn
        .nodes
        .iter()
        .filter(|s| {
            s.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(name_or_id))
        })
        .collect();

    match matches.len() {
        0 => {
            let available: Vec<String> = conn.nodes.iter().filter_map(|s| s.name.clone()).collect();
            Err(crate::exit::not_found(format!(
                "Project status '{}' not found. Available: {}",
                name_or_id,
                available.join(", ")
            )))
        }
        1 => Ok(matches[0].id.clone().unwrap_or_default()),
        _ => {
            let names: Vec<String> = matches.iter().filter_map(|s| s.name.clone()).collect();
            Err(anyhow::anyhow!(
                "Ambiguous project status '{}'. Matches: {}",
                name_or_id,
                names.join(", ")
            ))
        }
    }
}

/// Resolve project label names or UUIDs to a vec of project label UUIDs.
/// Matches case-insensitively on `name`.
pub async fn resolve_project_label_ids(
    client: &Client,
    names_or_ids: &[String],
) -> anyhow::Result<Vec<String>> {
    let all_uuids = names_or_ids
        .iter()
        .all(|s| uuid::Uuid::parse_str(s).is_ok());
    if all_uuids {
        return Ok(names_or_ids.to_vec());
    }

    let conn = client
        .project_labels::<ProjectLabelLookup>()
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;

    let mut resolved = Vec::with_capacity(names_or_ids.len());
    for item in names_or_ids {
        if uuid::Uuid::parse_str(item).is_ok() {
            resolved.push(item.clone());
        } else {
            let found = conn.nodes.iter().find(|l| {
                l.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(item))
            });
            match found {
                Some(label) => resolved.push(label.id.clone().unwrap_or_default()),
                None => {
                    let available: Vec<String> =
                        conn.nodes.iter().filter_map(|l| l.name.clone()).collect();
                    return Err(crate::exit::not_found(format!(
                        "Project label '{}' not found. Available: {}",
                        item,
                        available.join(", ")
                    )));
                }
            }
        }
    }
    Ok(resolved)
}

/// Parse a priority value from either a number (0-4) or a name.
///
/// Mapping defined by the Linear GraphQL schema on `IssueCreateInput.priority` and
/// `IssueUpdateInput.priority` (see `schema/schema.graphql`):
///
/// | Value | Schema label | `priorityLabel` from API |
/// |-------|-------------|--------------------------|
/// | 0     | No priority | No priority              |
/// | 1     | Urgent      | Urgent                   |
/// | 2     | High        | High                     |
/// | 3     | Normal      | Medium                   |
/// | 4     | Low         | Low                      |
///
/// Note: the schema says "Normal" but the API's `priorityLabel` field returns "Medium"
/// for priority 3. We accept both `"medium"` and `"normal"` as input.
pub fn parse_priority(s: &str) -> Result<i64, String> {
    let s = s.trim();
    if let Ok(n) = s.parse::<i64>() {
        if (0..=4).contains(&n) {
            return Ok(n);
        }
        return Err(format!(
            "invalid priority '{n}': valid values are 0-4 or none, urgent, high, medium, low"
        ));
    }
    match s.to_ascii_lowercase().as_str() {
        "none" => Ok(0),
        "urgent" => Ok(1),
        "high" => Ok(2),
        "medium" | "normal" => Ok(3),
        "low" => Ok(4),
        _ => Err(format!(
            "invalid priority '{s}': valid values are 0-4 or none, urgent, high, medium, low"
        )),
    }
}

/// Resolve a text flag value: `-` reads the text from stdin until EOF, byte for
/// byte (no trimming; Linear itself trims trailing whitespace from issue
/// descriptions), so markdown never goes through shell expansion. Any other value is returned as-is.
pub fn read_text_arg(value: Option<String>) -> anyhow::Result<Option<String>> {
    use std::io::IsTerminal;
    if value.as_deref() != Some("-") {
        return Ok(value);
    }
    let stdin = std::io::stdin();
    let is_terminal = stdin.is_terminal();
    read_text_arg_from(value, stdin.lock(), is_terminal)
}

/// [`read_text_arg`] with an explicit reader, for tests.
pub fn read_text_arg_from(
    value: Option<String>,
    mut reader: impl std::io::Read,
    is_terminal: bool,
) -> anyhow::Result<Option<String>> {
    if value.as_deref() != Some("-") {
        return Ok(value);
    }
    if is_terminal {
        anyhow::bail!(
            "`-` reads stdin, but stdin is a terminal. Pipe the text in, e.g. \
             `lineark comments create ENG-1 --body - <<'EOF'`"
        );
    }
    let mut text = String::new();
    reader
        .read_to_string(&mut text)
        .map_err(|e| anyhow::anyhow!("Failed to read text from stdin: {e}"))?;
    Ok(Some(text))
}

/// Fail when more than one text flag is `-`: stdin can only be read once.
pub fn ensure_single_stdin(values: &[Option<&str>]) -> anyhow::Result<()> {
    if values.iter().filter(|v| **v == Some("-")).count() > 1 {
        anyhow::bail!("only one flag can read stdin (`-`)");
    }
    Ok(())
}

#[cfg(test)]
mod text_arg_tests {
    use super::*;

    #[test]
    fn dash_reads_reader_byte_for_byte() {
        let text = "a `b` $HOME\n\n  trailing  \n";
        let got = read_text_arg_from(Some("-".into()), text.as_bytes(), false).unwrap();
        assert_eq!(got.as_deref(), Some(text));
    }

    #[test]
    fn dash_with_terminal_fails() {
        let err = read_text_arg_from(Some("-".into()), "x".as_bytes(), true).unwrap_err();
        assert!(err.to_string().contains("stdin is a terminal"), "{err}");
    }

    #[test]
    fn normal_value_passes_through() {
        let got = read_text_arg_from(Some("hello".into()), "ignored".as_bytes(), true).unwrap();
        assert_eq!(got.as_deref(), Some("hello"));
        assert_eq!(
            read_text_arg_from(None, "x".as_bytes(), true).unwrap(),
            None
        );
    }

    #[test]
    fn empty_stdin_gives_empty_string() {
        let got = read_text_arg_from(Some("-".into()), "".as_bytes(), false).unwrap();
        assert_eq!(got.as_deref(), Some(""));
    }

    #[test]
    fn two_stdin_flags_fail() {
        assert!(ensure_single_stdin(&[Some("-"), Some("text")]).is_ok());
        assert!(ensure_single_stdin(&[Some("-"), None]).is_ok());
        let err = ensure_single_stdin(&[Some("-"), Some("-")]).unwrap_err();
        assert!(err.to_string().contains("only one flag can read stdin"));
    }
}

/// Split ID arguments on whitespace and commas, so `"ENG-1 ENG-2,ENG-3"` (e.g. an
/// unsplit `$VAR` in zsh) gives three IDs. Empty pieces are dropped.
pub fn split_ids(args: Vec<String>, noun: &str) -> anyhow::Result<Vec<String>> {
    let ids: Vec<String> = args
        .iter()
        .flat_map(|a| a.split(|c: char| c.is_whitespace() || c == ','))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    if ids.is_empty() {
        anyhow::bail!("No {noun} IDs given (the arguments were empty).");
    }
    Ok(ids)
}

/// Fail with a hint when a single-ID argument holds several values.
pub fn ensure_single_id(value: &str) -> anyhow::Result<()> {
    if value.trim().contains(char::is_whitespace) {
        anyhow::bail!(
            "'{value}' looks like several values in one argument. zsh doesn't split $VAR; use ${{=VAR}} or an array."
        );
    }
    Ok(())
}

/// Which team `query` means, given `(key, name)` pairs: an exact key or name
/// (case-insensitive), else the one team whose name starts with it. `Err` holds
/// the indices of every prefix match when there are several (empty when none).
pub fn match_team(teams: &[(&str, &str)], query: &str) -> Result<usize, Vec<usize>> {
    if let Some(i) = match_team_exact(teams, query) {
        return Ok(i);
    }
    let q = query.to_lowercase();
    let prefixed: Vec<usize> = teams
        .iter()
        .enumerate()
        .filter(|(_, (_, name))| !q.is_empty() && name.to_lowercase().starts_with(&q))
        .map(|(i, _)| i)
        .collect();
    match prefixed.as_slice() {
        [one] => Ok(*one),
        _ => Err(prefixed),
    }
}

/// An exact key or name (case-insensitive, Unicode-aware), no prefixes.
pub fn match_team_exact(teams: &[(&str, &str)], query: &str) -> Option<usize> {
    let q = query.to_lowercase();
    teams
        .iter()
        .position(|(key, name)| key.to_lowercase() == q || name.to_lowercase() == q)
}

/// Like [`resolve_team_id`], but only an exact key, name or UUID: for destructive
/// commands, where a prefix shouldn't pick the target.
pub async fn resolve_team_id_exact(client: &Client, team_key: &str) -> anyhow::Result<String> {
    if uuid::Uuid::parse_str(team_key).is_ok() {
        return Ok(team_key.to_string());
    }
    let conn = client
        .teams::<TeamRef>()
        .first(250)
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    let pairs: Vec<(&str, &str)> = conn
        .nodes
        .iter()
        .map(|t| {
            (
                t.key.as_deref().unwrap_or(""),
                t.name.as_deref().unwrap_or(""),
            )
        })
        .collect();
    match match_team_exact(&pairs, team_key) {
        Some(i) => Ok(conn.nodes[i].id.clone().unwrap_or_default()),
        None => Err(crate::exit::not_found(format!(
            "Team '{}' not found (deleting needs the exact key, name or UUID). Available: {}",
            team_key,
            pairs
                .iter()
                .map(|(k, n)| format!("{k} ({n})"))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Resolve one team against an already-fetched list, with the error lineark prints.
fn pick_team(teams: &[TeamRef], query: &str) -> anyhow::Result<String> {
    let pairs: Vec<(&str, &str)> = teams
        .iter()
        .map(|t| {
            (
                t.key.as_deref().unwrap_or(""),
                t.name.as_deref().unwrap_or(""),
            )
        })
        .collect();
    let describe = |i: &usize| format!("{} ({})", pairs[*i].0, pairs[*i].1);
    match match_team(&pairs, query) {
        Ok(i) => Ok(teams[i].id.clone().unwrap_or_default()),
        Err(several) if !several.is_empty() => Err(anyhow::anyhow!(
            "Team '{}' is ambiguous: several team names start with it: {}",
            query,
            several.iter().map(describe).collect::<Vec<_>>().join(", ")
        )),
        Err(_) => Err(crate::exit::not_found(format!(
            "Team '{}' not found. Available: {}",
            query,
            (0..pairs.len())
                .map(|i| describe(&i))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

#[cfg(test)]
mod id_and_team_tests {
    use super::*;

    #[test]
    fn split_ids_on_spaces_and_commas() {
        let got = split_ids(
            vec![
                "ENG-1 ENG-2,ENG-3".into(),
                " ENG-4 ,, ".into(),
                "ENG-5".into(),
            ],
            "issue",
        )
        .unwrap();
        assert_eq!(got, vec!["ENG-1", "ENG-2", "ENG-3", "ENG-4", "ENG-5"]);
        assert_eq!(
            split_ids(vec!["ENG-1\tENG-2\nENG-3".into()], "issue").unwrap(),
            vec!["ENG-1", "ENG-2", "ENG-3"]
        );
        let err = split_ids(vec![",".into(), " ".into(), "".into()], "issue").unwrap_err();
        assert!(err.to_string().contains("No issue IDs given"), "{err}");
    }

    #[test]
    fn single_id_hint() {
        assert!(ensure_single_id("ENG-1").is_ok());
        assert!(ensure_single_id(" ENG-1 ").is_ok());
        let err = ensure_single_id("ENG-1 ENG-2").unwrap_err().to_string();
        assert!(err.contains("${=VAR}"), "{err}");
    }

    const TEAMS: &[(&str, &str)] = &[
        ("ENG", "Engineering"),
        ("PLT", "Platform/Infra"),
        ("DES", "Design"),
        ("DEV", "DevRel"),
    ];

    #[test]
    fn team_exact_key_and_name() {
        assert_eq!(match_team(TEAMS, "plt"), Ok(1));
        assert_eq!(match_team(TEAMS, "engineering"), Ok(0));
    }

    #[test]
    fn team_unique_name_prefix() {
        assert_eq!(match_team(TEAMS, "Platform"), Ok(1));
        assert_eq!(match_team(TEAMS, "plat"), Ok(1));
    }

    #[test]
    fn exact_name_beats_an_ambiguous_prefix() {
        let teams = [("DS", "Design"), ("DSS", "Design Systems")];
        assert_eq!(match_team(&teams, "design"), Ok(0));
        assert_eq!(match_team(&teams, "Design S"), Ok(1));
        let teams = [("EQ", "Équipe"), ("EQM", "Équipe Mobile")];
        assert_eq!(match_team(&teams, "équipe"), Ok(0));
    }

    #[test]
    fn exact_only_ignores_prefixes() {
        assert_eq!(match_team_exact(TEAMS, "plt"), Some(1));
        assert_eq!(match_team_exact(TEAMS, "Platform"), None);
    }

    #[test]
    fn team_ambiguous_prefix_and_no_match() {
        assert_eq!(match_team(TEAMS, "De"), Err(vec![2, 3]));
        assert_eq!(match_team(TEAMS, "Sales"), Err(vec![]));
        assert_eq!(match_team(TEAMS, ""), Err(vec![]));
    }
}

/// Linear's refusals when plain "@name" text matches an app user (a bot).
const MENTION_REFUSALS: &[&str] = &["Cannot mention multiple app users", "App user not valid"];

/// Explain Linear's app-user mention refusals: Linear reads "@name" in text as a
/// mention of an app user and can refuse the whole write, without saying that
/// the "@" text caused it. Other errors pass through unchanged.
pub fn with_mention_hint(e: anyhow::Error) -> anyhow::Error {
    let lower = crate::exit::render(&e).to_lowercase();
    if MENTION_REFUSALS
        .iter()
        .any(|m| lower.contains(&m.to_lowercase()))
    {
        // Framed keeps the error (and its exit code) in the chain.
        crate::exit::framed(
            "",
            e,
            "\nhint: Linear reads \"@name\" as a mention of an app user (bot), and refused it.\n      Write the name without \"@\".",
        )
    } else {
        e
    }
}

#[cfg(test)]
mod mention_hint_tests {
    use super::*;

    #[test]
    fn both_refusals_get_the_hint() {
        for msg in [
            "GraphQL errors in CommentCreate: Cannot mention multiple app users at \"commentCreate\"",
            "GraphQL errors in IssueUpdate: App user not valid at \"issueUpdate\"",
            "GraphQL errors in CommentCreate: cannot MENTION multiple app users",
        ] {
            let out = with_mention_hint(anyhow::anyhow!("{msg}")).to_string();
            assert_eq!(
                out,
                format!(
                    "{msg}\nhint: Linear reads \"@name\" as a mention of an app user (bot), and refused it.\n      Write the name without \"@\"."
                )
            );
        }
    }

    #[test]
    fn other_errors_pass_through() {
        let out = with_mention_hint(anyhow::anyhow!("HTTP error 503: down")).to_string();
        assert_eq!(out, "HTTP error 503: down");
    }
}

#[cfg(test)]
mod filter_tests {
    use super::filter;
    use lineark_sdk::generated::inputs::{
        CommentFilter, CycleFilter, DocumentFilter, IssueFilter, IssueLabelFilter, ProjectFilter,
        ProjectMilestoneFilter, WorkflowStateFilter,
    };
    use serde_json::json;

    /// Every filter shape the CLI builds, with every key it can set, passes strictly.
    #[test]
    fn cli_filter_shapes_are_valid() {
        let id = "00000000-0000-0000-0000-000000000001";
        for value in [
            // issues list (state either way), issues search, issues reorder.
            json!({
                "state": { "name": { "in": ["Todo", "Done"] } },
                "team": { "id": { "eq": id } },
                "labels": { "some": { "name": { "in": ["bug"] } } },
                "assignee": { "id": { "eq": id } },
                "creator": { "id": { "eq": id } },
                "cycle": { "id": { "eq": id } },
                "createdAt": { "gte": "2024-01-01" },
                "updatedAt": { "gte": "-P7D" },
                "project": { "id": { "eq": id } },
                "parent": { "id": { "eq": id } }
            }),
            json!({ "state": { "type": { "nin": ["completed", "canceled"] } } }),
            json!({ "team": { "id": { "in": [id] } }, "priority": { "in": [1.0, 2.0] } }),
        ] {
            filter::<IssueFilter>(value).unwrap();
        }
        filter::<IssueLabelFilter>(json!({ "team": { "id": { "eq": id } } })).unwrap();
        filter::<IssueLabelFilter>(json!({ "team": { "null": true } })).unwrap();
        filter::<ProjectFilter>(json!({ "name": { "eqIgnoreCase": "Alpha" } })).unwrap();
        filter::<ProjectFilter>(json!({ "lead": { "id": { "eq": id } } })).unwrap();
        filter::<CycleFilter>(
            json!({ "team": { "id": { "eq": id } }, "isActive": { "eq": true } }),
        )
        .unwrap();
        filter::<CycleFilter>(json!({ "number": { "eq": 3 }, "name": { "eq": "Sprint" } }))
            .unwrap();
        filter::<ProjectMilestoneFilter>(json!({ "project": { "id": { "eq": id } } })).unwrap();
        filter::<DocumentFilter>(json!({
            "project": { "id": { "eq": id } },
            "issue": { "id": { "eq": id } }
        }))
        .unwrap();
        filter::<CommentFilter>(json!({ "issue": { "id": { "eq": id } } })).unwrap();
        filter::<WorkflowStateFilter>(json!({ "team": { "id": { "eq": id } } })).unwrap();
    }

    #[test]
    fn typo_is_an_internal_error() {
        let err = filter::<IssueFilter>(json!({ "tema": { "id": { "eq": "x" } } })).unwrap_err();
        assert_eq!(
            err.to_string(),
            "internal error: invalid filter: unknown field(s): tema"
        );
    }
}
