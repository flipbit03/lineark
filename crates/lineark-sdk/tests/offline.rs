//! Tests that builder query parameters are correctly serialized into GraphQL variables.
//!
//! Uses wiremock to intercept HTTP requests and inspect the actual JSON body sent
//! to verify that each builder setter method produces the expected variable values.

use lineark_sdk::generated::types::*;
use lineark_sdk::{Client, GraphQLFields};
use serde_json::Value;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn setup(data_path: &str) -> (MockServer, Client) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                data_path: {
                    "nodes": [],
                    "pageInfo": { "hasNextPage": false, "endCursor": null }
                }
            }
        })))
        .mount(&server)
        .await;

    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    (server, client)
}

fn extract_variables(server_requests: &[wiremock::Request]) -> Value {
    assert_eq!(server_requests.len(), 1, "expected exactly one request");
    let body: Value = serde_json::from_slice(&server_requests[0].body).unwrap();
    body["variables"].clone()
}

// ── TeamsQueryBuilder ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn teams_first_sets_variable() {
    let (server, client) = setup("teams").await;
    let _ = client.teams::<Team>().first(42).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 42);
    assert_eq!(vars["last"], Value::Null);
}

#[tokio::test]
async fn teams_last_sets_variable() {
    let (server, client) = setup("teams").await;
    let _ = client.teams::<Team>().last(7).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["last"], 7);
    assert_eq!(vars["first"], Value::Null);
}

#[tokio::test]
async fn teams_before_after_set_variables() {
    let (server, client) = setup("teams").await;
    let _ = client
        .teams::<Team>()
        .before("cursor-abc")
        .after("cursor-xyz")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["before"], "cursor-abc");
    assert_eq!(vars["after"], "cursor-xyz");
}

#[tokio::test]
async fn teams_include_archived_sets_variable() {
    let (server, client) = setup("teams").await;
    let _ = client.teams::<Team>().include_archived(true).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["includeArchived"], true);
}

#[tokio::test]
async fn teams_all_params_chain() {
    let (server, client) = setup("teams").await;
    let _ = client
        .teams::<Team>()
        .first(10)
        .after("cur")
        .include_archived(false)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 10);
    assert_eq!(vars["after"], "cur");
    assert_eq!(vars["includeArchived"], false);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["last"], Value::Null);
}

#[tokio::test]
async fn teams_no_params_sends_all_null() {
    let (server, client) = setup("teams").await;
    let _ = client.teams::<Team>().send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], Value::Null);
    assert_eq!(vars["last"], Value::Null);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["after"], Value::Null);
    assert_eq!(vars["includeArchived"], Value::Null);
}

// ── UsersQueryBuilder ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn users_include_disabled_sets_variable() {
    let (server, client) = setup("users").await;
    let _ = client
        .users::<User>()
        .include_disabled(true)
        .last(5)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["includeDisabled"], true);
    assert_eq!(vars["last"], 5);
}

// ── SearchIssuesQueryBuilder (has required `term` arg) ──────────────────────────────

#[tokio::test]
async fn search_issues_term_is_required() {
    let (server, client) = setup("searchIssues").await;
    let _ = client
        .search_issues::<IssueSearchResult>("my query")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["term"], "my query");
}

#[tokio::test]
async fn search_issues_all_optional_params() {
    let (server, client) = setup("searchIssues").await;
    let _ = client
        .search_issues::<IssueSearchResult>("bug")
        .first(20)
        .include_comments(true)
        .team_id("team-uuid-123")
        .include_archived(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["term"], "bug");
    assert_eq!(vars["first"], 20);
    assert_eq!(vars["includeComments"], true);
    assert_eq!(vars["teamId"], "team-uuid-123");
    assert_eq!(vars["includeArchived"], true);
    // Unset optionals are null.
    assert_eq!(vars["last"], Value::Null);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["after"], Value::Null);
}

#[tokio::test]
async fn search_issues_string_setters_accept_str_ref() {
    let (server, client) = setup("searchIssues").await;
    // All string setters should accept &str (via impl Into<String>).
    let _ = client
        .search_issues::<IssueSearchResult>("term")
        .before("b")
        .after("a")
        .team_id("t")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["term"], "term");
    assert_eq!(vars["before"], "b");
    assert_eq!(vars["after"], "a");
    assert_eq!(vars["teamId"], "t");
}

// ── IssuesQueryBuilder ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn issues_first_and_include_archived() {
    let (server, client) = setup("issues").await;
    let _ = client
        .issues::<Issue>()
        .first(100)
        .include_archived(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 100);
    assert_eq!(vars["includeArchived"], true);
}

#[tokio::test]
async fn date_comparator_sends_relative_duration() {
    use lineark_sdk::generated::inputs::{DateComparator, IssueFilter};
    use lineark_sdk::{DateTimeOrDuration, IsoDuration};

    let (server, client) = setup("issues").await;
    let filter = IssueFilter {
        updated_at: DateComparator {
            gte: DateTimeOrDuration::from(IsoDuration::days(-7)).into(),
            ..Default::default()
        }
        .into(),
        ..Default::default()
    };
    let _ = client.issues::<Issue>().filter(filter).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(
        vars["filter"]["updatedAt"],
        serde_json::json!({ "gte": "-P7D" })
    );
}

// ── CyclesQueryBuilder ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn cycles_first_sets_variable() {
    let (server, client) = setup("cycles").await;
    let _ = client.cycles::<Cycle>().first(50).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 50);
}

// ── IssueLabelsQueryBuilder ─────────────────────────────────────────────────────────

#[tokio::test]
async fn issue_labels_first_sets_variable() {
    let (server, client) = setup("issueLabels").await;
    let _ = client.issue_labels::<IssueLabel>().first(250).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 250);
}

// ── ProjectsQueryBuilder ────────────────────────────────────────────────────────────

#[tokio::test]
async fn projects_last_and_before() {
    let (server, client) = setup("projects").await;
    let _ = client
        .projects::<Project>()
        .last(25)
        .before("cur-end")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["last"], 25);
    assert_eq!(vars["before"], "cur-end");
}

// ── WorkflowStatesQueryBuilder ──────────────────────────────────────────────────────

#[tokio::test]
async fn workflow_states_first_sets_variable() {
    let (server, client) = setup("workflowStates").await;
    let _ = client
        .workflow_states::<WorkflowState>()
        .first(50)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 50);
}

// ── DocumentsQueryBuilder ──────────────────────────────────────────────────────────

#[tokio::test]
async fn documents_first_sets_variable() {
    let (server, client) = setup("documents").await;
    let _ = client.documents::<Document>().first(20).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 20);
}

#[tokio::test]
async fn documents_last_sets_variable() {
    let (server, client) = setup("documents").await;
    let _ = client.documents::<Document>().last(8).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["last"], 8);
    assert_eq!(vars["first"], Value::Null);
}

#[tokio::test]
async fn documents_after_sets_variable() {
    let (server, client) = setup("documents").await;
    let _ = client
        .documents::<Document>()
        .first(10)
        .after("cursor-abc")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["after"], "cursor-abc");
}

#[tokio::test]
async fn documents_before_sets_variable() {
    let (server, client) = setup("documents").await;
    let _ = client
        .documents::<Document>()
        .before("cursor-end")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["before"], "cursor-end");
}

#[tokio::test]
async fn documents_include_archived_sets_variable() {
    let (server, client) = setup("documents").await;
    let _ = client
        .documents::<Document>()
        .include_archived(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["includeArchived"], true);
}

#[tokio::test]
async fn documents_all_params_chain() {
    let (server, client) = setup("documents").await;
    let _ = client
        .documents::<Document>()
        .first(15)
        .after("cur-start")
        .include_archived(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 15);
    assert_eq!(vars["after"], "cur-start");
    assert_eq!(vars["includeArchived"], true);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["last"], Value::Null);
}

#[tokio::test]
async fn documents_no_params_sends_all_null() {
    let (server, client) = setup("documents").await;
    let _ = client.documents::<Document>().send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], Value::Null);
    assert_eq!(vars["last"], Value::Null);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["after"], Value::Null);
    assert_eq!(vars["includeArchived"], Value::Null);
}

// ── IssueRelationsQueryBuilder ─────────────────────────────────────────────────────

#[tokio::test]
async fn issue_relations_first_sets_variable() {
    let (server, client) = setup("issueRelations").await;
    let _ = client
        .issue_relations::<IssueRelation>()
        .first(25)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 25);
}

#[tokio::test]
async fn issue_relations_last_sets_variable() {
    let (server, client) = setup("issueRelations").await;
    let _ = client
        .issue_relations::<IssueRelation>()
        .last(3)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["last"], 3);
    assert_eq!(vars["first"], Value::Null);
}

#[tokio::test]
async fn issue_relations_before_after_set_variables() {
    let (server, client) = setup("issueRelations").await;
    let _ = client
        .issue_relations::<IssueRelation>()
        .before("cursor-b")
        .after("cursor-a")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["before"], "cursor-b");
    assert_eq!(vars["after"], "cursor-a");
}

#[tokio::test]
async fn issue_relations_include_archived_sets_variable() {
    let (server, client) = setup("issueRelations").await;
    let _ = client
        .issue_relations::<IssueRelation>()
        .include_archived(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["includeArchived"], true);
}

#[tokio::test]
async fn issue_relations_all_params_chain() {
    let (server, client) = setup("issueRelations").await;
    let _ = client
        .issue_relations::<IssueRelation>()
        .first(30)
        .after("rel-cursor")
        .include_archived(false)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], 30);
    assert_eq!(vars["after"], "rel-cursor");
    assert_eq!(vars["includeArchived"], false);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["last"], Value::Null);
}

#[tokio::test]
async fn issue_relations_no_params_sends_all_null() {
    let (server, client) = setup("issueRelations").await;
    let _ = client.issue_relations::<IssueRelation>().send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["first"], Value::Null);
    assert_eq!(vars["last"], Value::Null);
    assert_eq!(vars["before"], Value::Null);
    assert_eq!(vars["after"], Value::Null);
    assert_eq!(vars["includeArchived"], Value::Null);
}

// ── Mutation variable tests ─────────────────────────────────────────────────

async fn setup_mutation(data_path: &str) -> (MockServer, Client) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                data_path: {
                    "success": true
                }
            }
        })))
        .mount(&server)
        .await;

    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    (server, client)
}

#[tokio::test]
async fn document_create_sends_input_variable() {
    use lineark_sdk::generated::inputs::DocumentCreateInput;

    let (server, client) = setup_mutation("documentCreate").await;
    let input = DocumentCreateInput {
        title: "Test Document".to_string(),
        content: "# Hello".to_string().into(),
        ..Default::default()
    };
    let _ = client.document_create::<Document>(input).await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["title"], "Test Document");
    assert_eq!(vars["input"]["content"], "# Hello");
}

#[tokio::test]
async fn document_update_sends_input_and_id() {
    use lineark_sdk::generated::inputs::DocumentUpdateInput;

    let (server, client) = setup_mutation("documentUpdate").await;
    let input = DocumentUpdateInput {
        title: "Updated Title".to_string().into(),
        ..Default::default()
    };
    let _ = client
        .document_update::<Document>(input, "doc-uuid-123".to_string())
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["title"], "Updated Title");
    assert_eq!(vars["id"], "doc-uuid-123");
}

#[tokio::test]
async fn document_delete_sends_id() {
    let (server, client) = setup_mutation("documentDelete").await;
    let _ = client
        .document_delete::<Document>("doc-uuid-456")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "doc-uuid-456");
}

#[tokio::test]
async fn issue_relation_create_sends_input() {
    use lineark_sdk::generated::enums::IssueRelationType;
    use lineark_sdk::generated::inputs::IssueRelationCreateInput;

    let (server, client) = setup_mutation("issueRelationCreate").await;
    let input = IssueRelationCreateInput {
        id: lineark_sdk::MaybeUndefined::Undefined,
        issue_id: "issue-a".to_string(),
        related_issue_id: "issue-b".to_string(),
        r#type: IssueRelationType::Blocks,
    };
    let _ = client
        .issue_relation_create::<IssueRelation>(input)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["issueId"], "issue-a");
    assert_eq!(vars["input"]["relatedIssueId"], "issue-b");
    assert_eq!(vars["input"]["type"], "blocks");
    assert_eq!(vars["overrideCreatedAt"], Value::Null);
}

#[tokio::test]
async fn file_upload_sends_required_params() {
    let (server, client) = setup_mutation("fileUpload").await;
    let _ = client
        .file_upload::<UploadFile>(1024, "image/png", "screenshot.png")
        .make_public(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["size"], 1024);
    assert_eq!(vars["contentType"], "image/png");
    assert_eq!(vars["filename"], "screenshot.png");
    assert_eq!(vars["makePublic"], true);
    assert_eq!(vars["metaData"], Value::Null);
}

#[tokio::test]
async fn image_upload_from_url_sends_url() {
    let (server, client) = setup_mutation("imageUploadFromUrl").await;
    let _ = client
        .image_upload_from_url("https://example.com/image.png".to_string())
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["url"], "https://example.com/image.png");
}

#[tokio::test]
async fn issue_archive_sends_id_and_trash() {
    let (server, client) = setup_mutation("issueArchive").await;
    let _ = client
        .issue_archive::<Issue>("issue-uuid-arch")
        .trash(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "issue-uuid-arch");
    assert_eq!(vars["trash"], true);
}

#[tokio::test]
async fn issue_archive_without_trash_sends_null() {
    let (server, client) = setup_mutation("issueArchive").await;
    let _ = client
        .issue_archive::<Issue>("issue-uuid-arch2")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "issue-uuid-arch2");
    assert_eq!(vars["trash"], Value::Null);
}

#[tokio::test]
async fn issue_unarchive_sends_id() {
    let (server, client) = setup_mutation("issueUnarchive").await;
    let _ = client
        .issue_unarchive::<Issue>("issue-uuid-unarch".to_string())
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "issue-uuid-unarch");
}

#[tokio::test]
async fn issue_delete_sends_id_and_permanently_delete() {
    let (server, client) = setup_mutation("issueDelete").await;
    let _ = client
        .issue_delete::<Issue>("issue-uuid-123")
        .permanently_delete(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "issue-uuid-123");
    assert_eq!(vars["permanentlyDelete"], true);
}

#[tokio::test]
async fn issue_delete_without_permanently_sends_null() {
    let (server, client) = setup_mutation("issueDelete").await;
    let _ = client.issue_delete::<Issue>("issue-uuid-456").send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "issue-uuid-456");
    assert_eq!(vars["permanentlyDelete"], Value::Null);
}

// ── Team mutation variable tests ────────────────────────────────────────

#[tokio::test]
async fn team_create_sends_input_variable() {
    use lineark_sdk::generated::inputs::TeamCreateInput;

    let (server, client) = setup_mutation("teamCreate").await;
    let input = TeamCreateInput {
        name: "Test Team".to_string(),
        key: "TST".to_string().into(),
        ..Default::default()
    };
    let _ = client.team_create::<Team>(input).send().await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["name"], "Test Team");
    assert_eq!(vars["input"]["key"], "TST");
    assert_eq!(vars["copySettingsFromTeamId"], Value::Null);
}

#[tokio::test]
async fn team_update_sends_input_and_id() {
    use lineark_sdk::generated::inputs::TeamUpdateInput;

    let (server, client) = setup_mutation("teamUpdate").await;
    let input = TeamUpdateInput {
        description: "Updated description".to_string().into(),
        ..Default::default()
    };
    let _ = client
        .team_update::<Team>(input, "team-uuid-123")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["description"], "Updated description");
    assert_eq!(vars["id"], "team-uuid-123");
    assert_eq!(vars["mapping"], Value::Null);
}

#[tokio::test]
async fn team_delete_sends_id() {
    let (server, client) = setup_mutation("teamDelete").await;
    let _ = client.team_delete("team-uuid-456".to_string()).await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "team-uuid-456");
}

#[tokio::test]
async fn team_membership_create_sends_input() {
    use lineark_sdk::generated::inputs::TeamMembershipCreateInput;
    use lineark_sdk::generated::types::TeamMembership;

    let (server, client) = setup_mutation("teamMembershipCreate").await;
    let input = TeamMembershipCreateInput {
        user_id: "user-uuid-abc".to_string(),
        team_id: "team-uuid-def".to_string(),
        ..Default::default()
    };
    let _ = client.team_membership_create::<TeamMembership>(input).await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["userId"], "user-uuid-abc");
    assert_eq!(vars["input"]["teamId"], "team-uuid-def");
}

#[tokio::test]
async fn team_membership_delete_sends_id() {
    let (server, client) = setup_mutation("teamMembershipDelete").await;
    let _ = client
        .team_membership_delete("membership-uuid-123")
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["id"], "membership-uuid-123");
    assert_eq!(vars["alsoLeaveParentTeams"], Value::Null);
}

// ── MaybeUndefined wire-format contract ──────────────────────────────────
//
// The central guarantee of the three-state wrapper: on a generated input
// struct, `Undefined` fields disappear from the payload entirely, `Null`
// fields serialize as JSON `null`, and `Value(v)` serializes as `v`. These
// tests pin the contract end-to-end through a real generated `*UpdateInput`
// without hitting the network, so a codegen change that silently breaks the
// mapping would fail offline CI.

#[test]
fn maybe_undefined_null_serializes_as_json_null_on_generated_input() {
    use lineark_sdk::generated::inputs::ProjectUpdateInput;
    use lineark_sdk::MaybeUndefined;

    let input = ProjectUpdateInput {
        lead_id: MaybeUndefined::Null,
        ..Default::default()
    };
    let json = serde_json::to_value(&input).unwrap();
    let obj = json
        .as_object()
        .expect("ProjectUpdateInput serializes to object");

    // Null fields are present with a JSON null.
    assert_eq!(obj.get("leadId"), Some(&Value::Null));
    // All other fields (still Undefined via Default) are omitted entirely.
    assert_eq!(
        obj.len(),
        1,
        "only the explicitly-set field should appear: {obj:?}"
    );
    assert!(!obj.contains_key("name"));
    assert!(!obj.contains_key("description"));
    assert!(!obj.contains_key("startDate"));
    assert!(!obj.contains_key("targetDate"));
}

#[test]
fn maybe_undefined_value_serializes_as_wrapped_value_on_generated_input() {
    use lineark_sdk::generated::inputs::ProjectUpdateInput;
    use lineark_sdk::MaybeUndefined;

    let input = ProjectUpdateInput {
        name: MaybeUndefined::Value("renamed".to_string()),
        lead_id: MaybeUndefined::Null,
        ..Default::default()
    };
    let json = serde_json::to_value(&input).unwrap();
    let obj = json.as_object().unwrap();

    assert_eq!(obj.get("name"), Some(&Value::String("renamed".to_string())));
    assert_eq!(obj.get("leadId"), Some(&Value::Null));
    assert_eq!(obj.len(), 2);
}

#[test]
fn maybe_undefined_roundtrip_preserves_null_but_collapses_undefined() {
    use lineark_sdk::generated::inputs::ProjectUpdateInput;
    use lineark_sdk::MaybeUndefined;

    // `Null` survives a JSON round-trip because the field is serialized and
    // then re-parsed. `Undefined` is dropped on serialize (via
    // skip_serializing_if) and the absent field deserializes back to
    // `Undefined` via `#[serde(default)]` — so the round-trip is
    // information-preserving for both states, even though they both collapse
    // to "no wire data" mid-flight.
    let original = ProjectUpdateInput {
        name: MaybeUndefined::Value("X".to_string()),
        lead_id: MaybeUndefined::Null,
        ..Default::default()
    };
    let json = serde_json::to_string(&original).unwrap();
    let restored: ProjectUpdateInput = serde_json::from_str(&json).unwrap();

    assert!(matches!(restored.name, MaybeUndefined::Value(ref s) if s == "X"));
    assert!(matches!(restored.lead_id, MaybeUndefined::Null));
    // Fields that were Undefined round-trip back to Undefined (omitted → absent
    // → default → Undefined).
    assert!(matches!(restored.description, MaybeUndefined::Undefined));
    assert!(matches!(restored.start_date, MaybeUndefined::Undefined));
}

// ── Payload-only mutations: `success: false` is an error ─────────────────────

#[tokio::test]
async fn payload_mutation_success_false_is_mutation_failed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "commentDelete": { "success": false, "entityId": "c-1" } }
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();

    let err = client.comment_delete("c-1".to_string()).await.unwrap_err();
    match &err {
        lineark_sdk::LinearError::MutationFailed {
            operation, payload, ..
        } => {
            assert_eq!(operation, "commentDelete");
            assert_eq!(payload["entityId"], "c-1");
        }
        other => panic!("expected MutationFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn payload_mutation_success_true_returns_payload() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "commentDelete": { "success": true, "entityId": "c-1" } }
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();

    let payload =
        serde_json::to_value(client.comment_delete("c-1".to_string()).await.unwrap()).unwrap();
    assert_eq!(payload["success"], true);
}

// ── Operation names ──────────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[allow(dead_code)]
struct TeamRow {
    id: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueRef {
    id: Option<String>,
}

/// A server that answers every request with `body`; returns it and a client.
async fn answering(body: Value) -> (MockServer, Client) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    (server, client)
}

fn empty_teams() -> Value {
    serde_json::json!({ "data": { "teams": {
        "nodes": [], "pageInfo": { "hasNextPage": false, "endCursor": null }
    } } })
}

/// (`operationName`, query) of the only request `server` received.
async fn sent_name(server: &MockServer) -> (Option<String>, String) {
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    (
        body.get("operationName")
            .and_then(|v| v.as_str())
            .map(String::from),
        body["query"].as_str().unwrap().to_string(),
    )
}

#[tokio::test]
async fn generated_query_sends_operation_name() {
    let (server, client) = answering(empty_teams()).await;
    client.teams::<TeamRow>().send().await.unwrap();
    let (name, query) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("Teams_TeamRow"));
    assert!(query.starts_with("query Teams_TeamRow"), "{query}");
}

#[tokio::test]
async fn same_root_field_different_types_get_different_names() {
    let (server, client) = answering(empty_teams()).await;
    client.teams::<Team>().send().await.unwrap();
    let (name, _) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("Teams_Team"));
}

#[tokio::test]
async fn mutation_sends_operation_name() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "issueCreate": { "success": true, "issue": { "id": "i-1" } }
    } }))
    .await;
    client
        .issue_create::<IssueRef>(Default::default())
        .await
        .unwrap();
    let (name, query) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("IssueCreate_IssueRef"));
    assert!(
        query.starts_with("mutation IssueCreate_IssueRef("),
        "{query}"
    );
}

#[tokio::test]
async fn payload_mutation_uses_plain_name() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "commentDelete": { "success": true }
    } }))
    .await;
    client.comment_delete("c-1".to_string()).await.unwrap();
    let (name, query) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("CommentDelete"));
    assert!(query.starts_with("mutation CommentDelete("), "{query}");
}

#[tokio::test]
async fn list_mutation_unwraps_vec() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "issueBatchUpdate": { "success": true, "issues": [] }
    } }))
    .await;
    client
        .issue_batch_update::<IssueRef>(Default::default(), vec!["i-1".into()])
        .await
        .unwrap();
    let (name, _) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("IssueBatchUpdate_IssueRef"));
}

#[tokio::test]
async fn override_names_everything() {
    let (server, client) = answering(empty_teams()).await;
    client
        .with_operation_name("PollMentions")
        .teams::<TeamRow>()
        .send()
        .await
        .unwrap();
    let (name, query) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("PollMentions"));
    assert!(query.starts_with("query PollMentions"), "{query}");
}

#[tokio::test]
async fn override_is_sanitized() {
    let (server, client) = answering(empty_teams()).await;
    client
        .with_operation_name("poll mentions!")
        .teams::<TeamRow>()
        .send()
        .await
        .unwrap();
    let (name, query) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("poll_mentions_"));
    assert!(query.starts_with("query poll_mentions_"), "{query}");
}

#[tokio::test]
async fn execute_keeps_caller_document_name() {
    let body = serde_json::json!({ "data": { "viewer": { "id": "u" } } });
    let (server, client) = answering(body.clone()).await;
    client
        .execute::<Value>(
            "query MyViewer { viewer { id } }",
            serde_json::json!({}),
            "viewer",
        )
        .await
        .unwrap();
    let (name, _) = sent_name(&server).await;
    assert_eq!(name.as_deref(), Some("MyViewer"));

    let (server, client) = answering(body).await;
    client
        .execute::<Value>("{ viewer { id } }", serde_json::json!({}), "viewer")
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    let sent: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert!(
        sent.get("operationName").is_none(),
        "an anonymous document sends no operationName: {sent}"
    );
}

// ── Mutation builders, typed payloads, typed scalar arguments ────────────────

/// The single request `server` received, as JSON.
async fn sent_body(server: &MockServer) -> Value {
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "expected exactly one request");
    serde_json::from_slice(&requests[0].body).unwrap()
}

#[tokio::test]
async fn issue_delete_builder_sends_permanently_delete_only_when_set() {
    let issue = serde_json::json!({ "data": {
        "issueDelete": { "success": true, "entity": { "id": "i-1" } }
    } });

    let (server, client) = answering(issue.clone()).await;
    let deleted = client
        .issue_delete::<IssueRef>("i-1")
        .permanently_delete(true)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.id.as_deref(), Some("i-1"));
    let body = sent_body(&server).await;
    assert_eq!(body["variables"]["id"], "i-1");
    assert_eq!(body["variables"]["permanentlyDelete"], true);
    assert_eq!(body["operationName"], "IssueDelete_IssueRef");

    let (server, client) = answering(issue).await;
    client.issue_delete::<IssueRef>("i-1").send().await.unwrap();
    let body = sent_body(&server).await;
    let vars = body["variables"].as_object().unwrap();
    assert_eq!(vars.get("id"), Some(&Value::from("i-1")));
    assert!(
        !vars.contains_key("permanentlyDelete"),
        "an unset optional argument is absent: {vars:?}"
    );
}

#[tokio::test]
async fn comment_delete_returns_typed_payload() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "commentDelete": { "lastSyncId": 42.0, "success": true, "entityId": "c-1" }
    } }))
    .await;
    let payload: DeletePayload = client.comment_delete("c-1".to_string()).await.unwrap();
    assert_eq!(payload.success, Some(true));
    assert_eq!(payload.entity_id.as_deref(), Some("c-1"));
    assert_eq!(payload.last_sync_id, Some(42.0));
    let (_, query) = sent_name(&server).await;
    assert!(
        query.contains("commentDelete(id: $id) { lastSyncId success entityId }"),
        "{query}"
    );
}

#[tokio::test]
async fn issue_label_create_builder_sends_only_set_optionals() {
    use lineark_sdk::generated::inputs::IssueLabelCreateInput;

    let input = || IssueLabelCreateInput {
        name: "bug".to_string(),
        ..Default::default()
    };

    let (server, client) = setup_mutation("issueLabelCreate").await;
    let _ = client
        .issue_label_create::<IssueLabel>(input())
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["input"]["name"], "bug");
    assert!(
        vars.get("replaceTeamLabels").is_none(),
        "replaceTeamLabels is absent unless set: {vars}"
    );

    let (server, client) = setup_mutation("issueLabelCreate").await;
    let _ = client
        .issue_label_create::<IssueLabel>(input())
        .replace_team_labels(true)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    assert_eq!(vars["replaceTeamLabels"], true);
}

#[tokio::test]
async fn issue_relation_create_sends_rfc3339_override_created_at() {
    use chrono::TimeZone;
    use lineark_sdk::generated::enums::IssueRelationType;
    use lineark_sdk::generated::inputs::IssueRelationCreateInput;

    let (server, client) = setup_mutation("issueRelationCreate").await;
    let input = IssueRelationCreateInput {
        id: lineark_sdk::MaybeUndefined::Undefined,
        issue_id: "issue-a".to_string(),
        related_issue_id: "issue-b".to_string(),
        r#type: IssueRelationType::Blocks,
    };
    let at = chrono::Utc.with_ymd_and_hms(2024, 5, 6, 7, 8, 9).unwrap();
    let _ = client
        .issue_relation_create::<IssueRelation>(input)
        .override_created_at(at)
        .send()
        .await;
    let vars = extract_variables(&server.received_requests().await.unwrap());
    let sent = vars["overrideCreatedAt"].as_str().expect("a string");
    assert_eq!(
        chrono::DateTime::parse_from_rfc3339(sent).unwrap(),
        at,
        "sent {sent}"
    );
    assert_eq!(sent, "2024-05-06T07:08:09Z");
}

#[tokio::test]
async fn upload_file_selects_headers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "fileUpload": { "success": false } }
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();

    let err = client
        .upload_file("a.png", "image/png", vec![1, 2, 3], true)
        .await
        .unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::MutationFailed { .. }),
        "{err:?}"
    );

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    // Built by the generated `file_upload` (named `FileUpload`, with the generated
    // variable list), not a hand-written document.
    assert!(
        query.starts_with("mutation FileUpload($metaData: JSON, $makePublic: Boolean, $size: Int!, $contentType: String!, $filename: String!) { fileUpload("),
        "{query}"
    );
    assert!(query.contains("success uploadFile { "), "{query}");
    assert!(query.contains("headers { key value }"), "{query}");
    assert!(query.contains("uploadUrl"), "{query}");
    assert!(query.contains("assetUrl"), "{query}");
    assert_eq!(body["operationName"], "FileUpload");
    assert_eq!(body["variables"]["size"], 3);
    assert_eq!(body["variables"]["makePublic"], true);
}

// ── Connection<T> and PageInfo as selections (#212) ─────────────────────────────

/// The `query` text of the only request `server` received.
async fn sent_query(server: &MockServer) -> String {
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "expected exactly one request");
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    body["query"].as_str().unwrap().to_string()
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    name: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueWithLabels {
    id: Option<String>,
    #[graphql(nested)]
    labels: lineark_sdk::Connection<LabelRow>,
}

#[tokio::test]
async fn nested_connection_deserializes_nodes_and_page_info() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "issue": {
                "id": "i-1",
                "labels": {
                    "nodes": [{ "name": "Bug" }, { "name": "Backend" }],
                    "pageInfo": {
                        "hasNextPage": true, "endCursor": "c-2",
                        "hasPreviousPage": false, "startCursor": "c-1"
                    }
                }
            } }
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();

    let issue = client
        .issue::<IssueWithLabels>("i-1".to_string())
        .await
        .unwrap();

    let query = sent_query(&server).await;
    assert!(
        query.contains(
            "labels { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } }"
        ),
        "{query}"
    );
    assert_eq!(issue.id.as_deref(), Some("i-1"));
    let names: Vec<_> = issue
        .labels
        .nodes
        .iter()
        .map(|l| l.name.as_deref().unwrap())
        .collect();
    assert_eq!(names, ["Bug", "Backend"]);
    let page = &issue.labels.page_info;
    assert!(page.has_next_page);
    assert_eq!(page.end_cursor.as_deref(), Some("c-2"));
    assert_eq!(page.has_previous_page, Some(false));
    assert_eq!(page.start_cursor.as_deref(), Some("c-1"));
}

#[tokio::test]
async fn root_connection_selects_full_page_info() {
    let (server, client) = setup("teams").await;
    client.teams::<Team>().send().await.unwrap();
    let query = sent_query(&server).await;
    assert!(
        query.contains("pageInfo { hasNextPage endCursor hasPreviousPage startCursor }"),
        "{query}"
    );
}
