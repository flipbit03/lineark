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

// ── Arguments on nested fields (#213) ───────────────────────────────────────────

use lineark_sdk::generated::enums::PaginationOrderBy;
use lineark_sdk::generated::inputs::IssueLabelFilter;
use lineark_sdk::Connection;

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[allow(dead_code)]
struct CommentRow {
    body: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct ReadIssue {
    identifier: Option<String>,
    #[graphql(nested, args(first = 250))]
    labels: Connection<LabelRow>,
    #[graphql(nested, args(first = 100, order_by = PaginationOrderBy::CreatedAt))]
    comments: Connection<CommentRow>,
}

/// The one variable in `vars` named `<field>_<8 hex digits>_<arg>`.
fn nested_var(vars: &Value, field: &str, arg: &str) -> String {
    let found: Vec<&String> = vars
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| {
            k.strip_prefix(&format!("{field}_"))
                .and_then(|rest| rest.strip_suffix(&format!("_{arg}")))
                .is_some_and(|h| h.len() == 8 && h.chars().all(|c| c.is_ascii_hexdigit()))
        })
        .collect();
    assert_eq!(found.len(), 1, "one `{field}_<h>_{arg}` in {vars}");
    found[0].clone()
}

/// The variable definitions of `query`: the text between the first `(` and the
/// `)` before the first `{`, or `""`.
fn header(query: &str) -> &str {
    let head = &query[..query.find('{').unwrap()];
    match (head.find('('), head.rfind(')')) {
        (Some(open), Some(close)) => &head[open + 1..close],
        _ => "",
    }
}

fn issue_with_lists() -> Value {
    serde_json::json!({ "data": { "issue": {
        "identifier": "ENG-1",
        "labels": { "nodes": [] },
        "comments": { "nodes": [] }
    } } })
}

#[tokio::test]
async fn nested_args_are_declared_and_sent() {
    let (server, client) = answering(issue_with_lists()).await;
    let issue = client
        .issue::<ReadIssue>("ENG-1".to_string())
        .await
        .unwrap();
    assert_eq!(issue.identifier.as_deref(), Some("ENG-1"));

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = &body["variables"];
    let labels_first = nested_var(vars, "labels", "first");
    let comments_first = nested_var(vars, "comments", "first");
    let comments_order = nested_var(vars, "comments", "orderBy");

    let head = header(query);
    assert!(head.starts_with("$id: String!"), "{query}");
    assert!(head.contains(&format!("${labels_first}: Int")), "{query}");
    assert!(head.contains(&format!("${comments_first}: Int")), "{query}");
    assert!(
        head.contains(&format!("${comments_order}: PaginationOrderBy")),
        "{query}"
    );
    assert!(
        query.contains(&format!(
            "labels(first: ${labels_first}) {{ nodes {{ name }}"
        )),
        "{query}"
    );
    assert!(
        query.contains(&format!(
            "comments(first: ${comments_first}, orderBy: ${comments_order}) {{"
        )),
        "{query}"
    );
    assert_eq!(vars["id"], "ENG-1");
    assert_eq!(vars[&labels_first], 250);
    assert_eq!(vars[&comments_first], 100);
    assert_eq!(vars[&comments_order], "createdAt");
    assert_eq!(vars.as_object().unwrap().len(), 4, "{vars}");
}

fn bug_labels() -> IssueLabelFilter {
    lineark_sdk::strict::from_value(serde_json::json!({ "name": { "eq": "Bug" } })).unwrap()
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct ChildWithLabels {
    id: Option<String>,
    #[graphql(nested, args(first = 3, filter = bug_labels()))]
    labels: Connection<LabelRow>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct ParentWithChildLabels {
    id: Option<String>,
    #[graphql(nested, args(first = 250))]
    labels: Connection<LabelRow>,
    #[graphql(nested, args(first = 5))]
    children: Connection<ChildWithLabels>,
}

#[tokio::test]
async fn nested_args_at_depth_two() {
    let (server, client) =
        answering(serde_json::json!({ "data": { "issue": { "id": "i-1" } } })).await;
    // Only the request matters here.
    let _ = client
        .issue::<ParentWithChildLabels>("i-1".to_string())
        .await;

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = body["variables"].as_object().unwrap();
    // `id` plus four nested variables, all distinct.
    assert_eq!(vars.len(), 5, "{vars:?}");
    let nested: Vec<&String> = vars.keys().filter(|k| *k != "id").collect();
    let head = header(query);
    for name in &nested {
        assert_eq!(
            head.matches(&format!("${name}:")).count(),
            1,
            "{name} declared once: {query}"
        );
        assert!(
            query[query.find('{').unwrap()..].contains(&format!("${name}")),
            "{name} used in the selection: {query}"
        );
    }
    let first_values: Vec<i64> = {
        let mut v: Vec<i64> = nested
            .iter()
            .filter(|k| k.ends_with("_first"))
            .map(|k| vars[*k].as_i64().unwrap())
            .collect();
        v.sort();
        v
    };
    assert_eq!(first_values, [3, 5, 250]);
    let filter = nested.iter().find(|k| k.ends_with("_filter")).unwrap();
    assert!(
        head.contains(&format!("${filter}: IssueLabelFilter")),
        "{query}"
    );
    assert_eq!(
        vars[*filter],
        serde_json::json!({ "name": { "eq": "Bug" } })
    );
    // The child's labels sit inside `children(first: …)`.
    let children_first = nested_var(&body["variables"], "children", "first");
    let inner = &query[query
        .find(&format!("children(first: ${children_first})"))
        .unwrap()..];
    assert!(inner.contains(&format!("filter: ${filter}")), "{query}");
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct Related {
    id: Option<String>,
    #[graphql(nested, args(first = 2))]
    labels: Connection<LabelRow>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct Family {
    id: Option<String>,
    #[graphql(nested)]
    parent: Option<Related>,
    #[graphql(nested)]
    children: Connection<Related>,
}

#[tokio::test]
async fn same_type_twice_is_declared_once() {
    let (server, client) =
        answering(serde_json::json!({ "data": { "issue": { "id": "i-1" } } })).await;
    // Only the request matters here.
    let _ = client.issue::<Family>("i-1".to_string()).await;

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let labels_first = nested_var(&body["variables"], "labels", "first");
    assert_eq!(body["variables"][&labels_first], 2);
    assert_eq!(body["variables"].as_object().unwrap().len(), 2);
    assert_eq!(
        query.matches(&format!("${labels_first}:")).count(),
        1,
        "declared once: {query}"
    );
    assert_eq!(
        query
            .matches(&format!("labels(first: ${labels_first})"))
            .count(),
        2,
        "used by `parent` and by `children`: {query}"
    );
}

#[tokio::test]
async fn mutation_declares_nested_args() {
    use lineark_sdk::generated::inputs::IssueCreateInput;
    let (server, client) = answering(serde_json::json!({ "data": { "issueCreate": {
        "success": true,
        "issue": { "identifier": "ENG-2", "labels": { "nodes": [] }, "comments": { "nodes": [] } }
    } } }))
    .await;
    let input = IssueCreateInput {
        title: Some("New".to_string()).into(),
        team_id: "t-1".to_string(),
        ..Default::default()
    };
    let issue = client.issue_create::<ReadIssue>(input).await.unwrap();
    assert_eq!(issue.identifier.as_deref(), Some("ENG-2"));

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = &body["variables"];
    let labels_first = nested_var(vars, "labels", "first");
    let comments_order = nested_var(vars, "comments", "orderBy");
    assert!(
        query.starts_with(&format!(
            "mutation IssueCreate_ReadIssue($input: IssueCreateInput!, ${labels_first}: Int, "
        )),
        "{query}"
    );
    assert!(
        header(query).contains(&format!("${comments_order}: PaginationOrderBy")),
        "{query}"
    );
    assert!(
        query.contains(&format!("labels(first: ${labels_first})")),
        "{query}"
    );
    assert_eq!(vars["input"]["title"], "New");
    assert_eq!(vars[&labels_first], 250);
    assert_eq!(vars[&comments_order], "createdAt");
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueRowWithLabels {
    id: Option<String>,
    #[graphql(nested, args(first = 10))]
    labels: Connection<LabelRow>,
}

#[tokio::test]
async fn connection_query_declares_nested_args() {
    let (server, client) = setup("issues").await;
    client
        .issues::<IssueRowWithLabels>()
        .first(5)
        .send()
        .await
        .unwrap();

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = &body["variables"];
    let labels_first = nested_var(vars, "labels", "first");
    let head = header(query);
    // Root arguments first (all declared, as before), then the nested ones.
    assert!(head.starts_with("$filter: IssueFilter, "), "{query}");
    assert!(
        head.ends_with(&format!("$sort: [IssueSortInput!], ${labels_first}: Int")),
        "{query}"
    );
    assert!(query.contains("issues(filter: $filter"), "{query}");
    assert!(
        query.contains(&format!(
            "nodes {{ id labels(first: ${labels_first}) {{ nodes {{ name }}"
        )),
        "{query}"
    );
    assert_eq!(vars["first"], 5);
    assert_eq!(vars[&labels_first], 10);
    assert_eq!(vars.as_object().unwrap().len(), 2, "{vars}");
}

/// Without nested arguments, the query text is what it was before #213.
#[tokio::test]
async fn no_nested_args_keeps_query_text() {
    let (server, client) = answering(empty_teams()).await;
    client.teams::<TeamRow>().send().await.unwrap();
    let body = sent_body(&server).await;
    assert_eq!(
        body["query"],
        "query Teams_TeamRow($filter: TeamFilter, $before: String, $after: String, $first: Int, $last: Int, $includeArchived: Boolean, $orderBy: PaginationOrderBy) { teams(filter: $filter, before: $before, after: $after, first: $first, last: $last, includeArchived: $includeArchived, orderBy: $orderBy) { nodes { id } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } }"
    );
    assert_eq!(body["variables"], serde_json::json!({}));
}

/// The derive's compile errors (`tests/compile_fail/*.rs`, with their `.stderr`).
/// One platform only: rustc's wording is the same everywhere, and trybuild builds
/// the SDK again. Refresh after a rustc update with
/// `TRYBUILD=overwrite cargo test -p lineark-sdk --test offline compile_fail`.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/compile_fail/*.rs");
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct TeamCount {
    id: Option<String>,
    #[graphql(args(include_archived = true))]
    issue_count: Option<i64>,
}

/// `args(…)` on a scalar field (no `nested`).
#[tokio::test]
async fn scalar_field_args_are_sent() {
    let (server, client) =
        answering(serde_json::json!({ "data": { "team": { "id": "t-1", "issueCount": 7 } } }))
            .await;
    let team = client.team::<TeamCount>("t-1".to_string()).await.unwrap();
    assert_eq!(team.issue_count, Some(7));
    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let var = nested_var(&body["variables"], "issueCount", "includeArchived");
    assert!(
        header(query).contains(&format!("${var}: Boolean")),
        "{query}"
    );
    assert!(
        query.contains(&format!("{{ id issueCount(includeArchived: ${var}) }}")),
        "{query}"
    );
    assert_eq!(body["variables"][&var], true);
}

// ── Aliases: `#[graphql(field = "…")]` (#217) ────────────────────────────────

fn open_filter() -> lineark_sdk::generated::inputs::IssueFilter {
    lineark_sdk::strict::from_value(serde_json::json!({
        "state": { "type": { "nin": ["completed", "canceled"] } }
    }))
    .unwrap()
}

fn done_filter() -> lineark_sdk::generated::inputs::IssueFilter {
    lineark_sdk::strict::from_value(serde_json::json!({
        "state": { "type": { "eq": "completed" } }
    }))
    .unwrap()
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct ChildRow {
    identifier: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct IssueChildren {
    #[graphql(field = "children", nested, args(filter = open_filter()))]
    open_children: Connection<ChildRow>,
    #[graphql(field = "children", nested, args(filter = done_filter()))]
    done_children: Connection<ChildRow>,
}

const PAGE_INFO: &str = "pageInfo { hasNextPage endCursor hasPreviousPage startCursor }";

/// The same schema field twice, under two response keys, with two variables.
#[test]
fn alias_selects_same_field_twice() {
    let args = <IssueChildren as GraphQLFields>::arguments();
    let names: Vec<&str> = args.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names.len(), 2, "{args:?}");
    let open = names[0].strip_suffix("_filter").unwrap();
    let done = names[1].strip_suffix("_filter").unwrap();
    for (prefix, key) in [(open, "openChildren"), (done, "doneChildren")] {
        let hash = prefix.strip_prefix(&format!("{key}_")).expect(prefix);
        assert!(
            hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()),
            "{prefix}"
        );
    }
    assert_ne!(names[0], names[1]);
    assert!(args.iter().all(|a| a.gql_type == "IssueFilter"), "{args:?}");
    assert_eq!(args[0].value, serde_json::json!(open_filter()));
    assert_eq!(args[1].value, serde_json::json!(done_filter()));
    assert_eq!(
        <IssueChildren as GraphQLFields>::selection(),
        format!(
            "openChildren: children(filter: ${open}_filter) {{ nodes {{ identifier }} {PAGE_INFO} }} \
             doneChildren: children(filter: ${done}_filter) {{ nodes {{ identifier }} {PAGE_INFO} }}"
        )
    );
}

#[tokio::test]
async fn alias_deserializes_both_lists() {
    let page = serde_json::json!({ "hasNextPage": false, "endCursor": null });
    let (server, client) = answering(serde_json::json!({ "data": { "issue": {
        "openChildren": { "nodes": [{ "identifier": "ENG-2" }], "pageInfo": page },
        "doneChildren": {
            "nodes": [{ "identifier": "ENG-3" }, { "identifier": "ENG-4" }],
            "pageInfo": page
        }
    } } }))
    .await;
    let issue = client
        .issue::<IssueChildren>("ENG-1".to_string())
        .await
        .unwrap();
    let ids = |c: &Connection<ChildRow>| -> Vec<String> {
        c.nodes
            .iter()
            .map(|n| n.identifier.clone().unwrap())
            .collect()
    };
    assert_eq!(ids(&issue.open_children), ["ENG-2"]);
    assert_eq!(ids(&issue.done_children), ["ENG-3", "ENG-4"]);

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = &body["variables"];
    let open = nested_var(vars, "openChildren", "filter");
    let done = nested_var(vars, "doneChildren", "filter");
    let head = header(query);
    assert!(head.contains(&format!("${open}: IssueFilter")), "{query}");
    assert!(head.contains(&format!("${done}: IssueFilter")), "{query}");
    assert!(
        query.contains(&format!("openChildren: children(filter: ${open})")),
        "{query}"
    );
    assert!(
        query.contains(&format!("doneChildren: children(filter: ${done})")),
        "{query}"
    );
    assert_eq!(vars[&open], serde_json::json!(open_filter()));
    assert_eq!(vars[&done], serde_json::json!(done_filter()));
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
struct NotificationKind {
    id: String,
    #[graphql(field = "type")]
    kind: Option<String>,
}

/// A schema field named after a Rust keyword, under a clearer name.
#[tokio::test]
async fn field_renames_keyword() {
    assert_eq!(
        <NotificationKind as GraphQLFields>::selection(),
        "id kind: type"
    );
    let (server, client) = answering(serde_json::json!({ "data": { "notification": {
        "id": "n-1", "kind": "issueAssignedToYou"
    } } }))
    .await;
    let n = client
        .notification::<NotificationKind>("n-1".to_string())
        .await
        .unwrap();
    assert_eq!(n.id, "n-1");
    assert_eq!(n.kind.as_deref(), Some("issueAssignedToYou"));
    let query = sent_query(&server).await;
    assert!(query.contains("{ id kind: type }"), "{query}");
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct TitleOnly {
    #[graphql(field = "title")]
    title: String,
}

#[test]
fn field_equal_to_key_emits_no_alias() {
    assert_eq!(<TitleOnly as GraphQLFields>::selection(), "title");
}

// Two lean types with one name in different modules whose `args` read the same but
// evaluate differently: their variables must not be shared (review of #213).
mod same_name_a {
    use super::*;
    const N: i64 = 3;
    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Issue)]
    #[allow(dead_code)]
    pub struct Row {
        #[graphql(nested, args(first = N))]
        labels: Connection<LabelRow>,
    }
}
mod same_name_b {
    use super::*;
    const N: i64 = 7;
    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Issue)]
    #[allow(dead_code)]
    pub struct Row {
        #[graphql(nested, args(first = N))]
        labels: Connection<LabelRow>,
    }
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct TwoModules {
    #[graphql(nested)]
    parent: Option<same_name_a::Row>,
    #[graphql(nested)]
    children: Connection<same_name_b::Row>,
}

#[test]
fn same_named_types_in_two_modules_get_their_own_variables() {
    let args = <TwoModules as GraphQLFields>::arguments();
    let mut values: Vec<i64> = args.iter().map(|a| a.value.as_i64().unwrap()).collect();
    values.sort();
    assert_eq!(values, [3, 7], "{args:?}");
    assert_ne!(args[0].name, args[1].name);
    let mut vars = serde_json::Map::new();
    let decls = lineark_sdk::field_selection::declare(args, &mut vars);
    assert_eq!(decls.len(), 2, "{decls:?}");
    let selection = <TwoModules as GraphQLFields>::selection();
    for (name, _) in &vars {
        assert!(selection.contains(&format!("${name}")), "{selection}");
    }
}

#[test]
#[should_panic(expected = "set to two different values")]
fn declare_refuses_one_nested_name_with_two_values() {
    let arg = |v: i64| lineark_sdk::Argument {
        name: "labels_00000000_first".into(),
        gql_type: "Int",
        value: v.into(),
    };
    let mut vars = serde_json::Map::new();
    lineark_sdk::field_selection::declare(vec![arg(3), arg(7)], &mut vars);
}

// ── Interfaces and unions (#214) ────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct MentionIssue {
    identifier: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
struct MentionRow {
    #[graphql(typename)]
    #[serde(rename = "__typename")]
    kind: String,
    id: String,
    #[graphql(on = IssueNotification, nested)]
    comment: Option<CommentRow>,
    #[graphql(on = IssueNotification, nested)]
    issue: Option<MentionIssue>,
}

#[tokio::test]
async fn notifications_select_inline_fragments() {
    let (server, client) = answering(serde_json::json!({ "data": { "notifications": {
        "nodes": [
            {
                "__typename": "IssueNotification",
                "id": "n-1",
                "comment": { "body": "@me look" },
                "issue": { "identifier": "ENG-1" }
            },
            { "__typename": "ProjectNotification", "id": "n-2" }
        ],
        "pageInfo": { "hasNextPage": false, "endCursor": null }
    } } }))
    .await;
    let page = client
        .notifications::<MentionRow>()
        .first(5)
        .send()
        .await
        .unwrap();

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    assert!(
        query.contains(
            "nodes { __typename id ... on IssueNotification { comment { body } issue { identifier } } }"
        ),
        "{query}"
    );
    assert_eq!(body["variables"]["first"], 5);

    assert_eq!(page.nodes.len(), 2);
    let issue = &page.nodes[0];
    assert_eq!(issue.kind, "IssueNotification");
    assert_eq!(issue.id, "n-1");
    assert_eq!(
        issue.comment.as_ref().unwrap().body.as_deref(),
        Some("@me look")
    );
    assert_eq!(
        issue.issue.as_ref().unwrap().identifier.as_deref(),
        Some("ENG-1")
    );
    let project = &page.nodes[1];
    assert_eq!(project.kind, "ProjectNotification");
    assert!(project.comment.is_none());
    assert!(project.issue.is_none());
}

#[tokio::test]
async fn notifications_full_type_deserializes() {
    let (server, client) = answering(serde_json::json!({ "data": { "notifications": {
        "nodes": [{
            "__typename": "IssueNotification",
            "id": "n-1",
            "type": "issueMention",
            "category": "mentions",
            "readAt": null
        }],
        "pageInfo": { "hasNextPage": false, "endCursor": null }
    } } }))
    .await;
    let page = client.notifications::<Notification>().send().await.unwrap();
    let n = &page.nodes[0];
    assert_eq!(n.typename.as_deref(), Some("IssueNotification"));
    assert_eq!(n.id.as_deref(), Some("n-1"));
    assert_eq!(n.r#type.as_deref(), Some("issueMention"));
    assert!(n.read_at.is_none());

    // The interface's full selection: `__typename` and its scalar fields.
    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    assert!(
        query.contains("nodes { __typename id createdAt "),
        "{query}"
    );
}

#[test]
fn union_enum_deserializes_known_and_unknown_members() {
    let content: AgentActivityContent = serde_json::from_value(serde_json::json!({
        "__typename": "AgentActivityResponseContent",
        "type": "response",
        "body": "Done."
    }))
    .unwrap();
    match content {
        AgentActivityContent::AgentActivityResponseContent(r) => {
            assert_eq!(r.body.as_deref(), Some("Done."));
            assert!(matches!(
                r.r#type,
                Some(lineark_sdk::generated::enums::AgentActivityType::Response)
            ));
        }
        other => panic!("expected a response, got {other:?}"),
    }

    // A member Linear might add later.
    let content: AgentActivityContent = serde_json::from_value(serde_json::json!({
        "__typename": "AgentActivityHandoffContent",
        "type": "handoff",
        "target": "someone"
    }))
    .unwrap();
    assert!(matches!(content, AgentActivityContent::Unknown));

    // Inside its parent type, and its full selection.
    let activity: AgentActivity = serde_json::from_value(serde_json::json!({
        "id": "a-1",
        "content": { "__typename": "AgentActivityThoughtContent", "type": "thought", "body": "Hmm" }
    }))
    .unwrap();
    assert!(matches!(
        activity.content,
        Some(AgentActivityContent::AgentActivityThoughtContent(_))
    ));
    let selection = <AgentActivityContent as GraphQLFields>::selection();
    assert!(selection.starts_with("__typename ... on AgentActivityThoughtContent { "));
    assert!(selection.contains("... on AgentActivityResponseContent { type body }"));
}

mod renamed_possible_type {
    use super::*;
    use lineark_sdk::generated::types::IssueNotification as IN;

    /// `on = IN`, an alias: the fragment still names `IssueNotification`.
    #[derive(Debug, Default, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Notification)]
    #[serde(rename_all = "camelCase", default)]
    #[allow(dead_code)]
    pub struct AliasRow {
        pub id: Option<String>,
        #[graphql(on = IN)]
        pub comment_id: String,
    }
}

#[test]
fn fragment_names_the_type_not_the_alias() {
    assert_eq!(
        <renamed_possible_type::AliasRow as GraphQLFields>::selection(),
        "id ... on IssueNotification { commentId }"
    );
}

/// Fields of one type share one fragment, in first-appearance order; `args` on an
/// `on` field are the fragment type's.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Node)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct NodeRow {
    #[graphql(typename)]
    #[serde(rename = "__typename")]
    typename: Option<String>,
    #[graphql(on = Issue, nested, args(first = 3))]
    labels: Option<Connection<LabelRow>>,
    #[graphql(on = Team)]
    key: Option<String>,
    id: Option<String>,
    #[graphql(on = Issue)]
    identifier: Option<String>,
    #[graphql(on = Team, args(include_archived = true))]
    issue_count: Option<i64>,
}

#[test]
fn fragments_group_by_type_and_take_its_args() {
    let selection = <NodeRow as GraphQLFields>::selection();
    let args = <NodeRow as GraphQLFields>::arguments();
    assert_eq!(args.len(), 2, "{args:?}");
    let labels = args.iter().find(|a| a.name.starts_with("labels_")).unwrap();
    let count = args
        .iter()
        .find(|a| a.name.starts_with("issueCount_"))
        .unwrap();
    assert_eq!(labels.value, 3);
    assert_eq!(count.value, true);
    assert_eq!(count.gql_type, "Boolean");
    assert_eq!(
        selection,
        format!(
            "__typename ... on Issue {{ labels(first: ${}) {{ nodes {{ name }} pageInfo {{ hasNextPage endCursor hasPreviousPage startCursor }} }} identifier }} \
             ... on Team {{ key issueCount(includeArchived: ${}) }} id",
            labels.name, count.name
        )
    );
}

/// The same field on two fragment types gets two variable names.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Node)]
#[allow(dead_code)]
struct OnIssueLabels {
    #[graphql(on = Issue, nested, args(first = 3))]
    labels: Option<Connection<LabelRow>>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectLabel)]
#[allow(dead_code)]
struct ProjectLabelRow {
    name: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Node)]
#[allow(dead_code)]
struct OnProjectLabels {
    #[graphql(on = Project, nested, args(first = 3))]
    labels: Option<Connection<ProjectLabelRow>>,
}

#[test]
fn same_field_on_two_fragment_types_gets_two_names() {
    let a = <OnIssueLabels as GraphQLFields>::arguments();
    let b = <OnProjectLabels as GraphQLFields>::arguments();
    assert_ne!(a[0].name, b[0].name);
}

// ── Enums over interfaces and unions (#215) ─────────────────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueNotification)]
struct IssueNotifRow {
    id: String,
    #[graphql(nested)]
    issue: Option<MentionIssue>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectNotification)]
#[serde(rename_all = "camelCase")]
struct ProjectNotifRow {
    id: String,
    project_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox {
    IssueNotification(IssueNotifRow),
    #[serde(rename = "ProjectNotification")]
    Project(ProjectNotifRow),
    #[serde(other)]
    Other,
}

#[test]
fn enum_over_interface_selects_one_fragment_per_variant() {
    assert_eq!(
        <Inbox as GraphQLFields>::selection(),
        "__typename ... on IssueNotification { id issue { identifier } } \
         ... on ProjectNotification { id projectId }"
    );
    assert!(<Inbox as GraphQLFields>::arguments().is_empty());
    fn full_type<T: GraphQLFields<FullType = Notification>>() {}
    full_type::<Inbox>();
}

#[tokio::test]
async fn enum_over_interface_deserializes_by_typename() {
    let (server, client) = answering(serde_json::json!({ "data": { "notifications": {
        "nodes": [
            {
                "__typename": "IssueNotification",
                "id": "n-1",
                "issue": { "identifier": "ENG-1" }
            },
            { "__typename": "ProjectNotification", "id": "n-2", "projectId": "p-1" },
            { "__typename": "PostNotification" }
        ],
        "pageInfo": { "hasNextPage": false, "endCursor": null }
    } } }))
    .await;
    let page = client
        .notifications::<Inbox>()
        .first(10)
        .send()
        .await
        .unwrap();

    let query = sent_query(&server).await;
    assert!(
        query.contains(&format!("nodes {{ {} }}", Inbox::selection())),
        "{query}"
    );

    assert_eq!(page.nodes.len(), 3);
    match &page.nodes[0] {
        Inbox::IssueNotification(n) => {
            assert_eq!(n.id, "n-1");
            assert_eq!(
                n.issue.as_ref().unwrap().identifier.as_deref(),
                Some("ENG-1")
            );
        }
        other => panic!("expected an issue notification, got {other:?}"),
    }
    match &page.nodes[1] {
        Inbox::Project(n) => {
            assert_eq!(n.id, "n-2");
            assert_eq!(n.project_id.as_deref(), Some("p-1"));
        }
        other => panic!("expected a project notification, got {other:?}"),
    }
    assert!(matches!(page.nodes[2], Inbox::Other), "{:?}", page.nodes[2]);
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = AgentActivityResponseContent)]
struct ResponseRow {
    body: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = AgentActivityActionContent)]
struct ActionRow {
    action: Option<String>,
    result: Option<String>,
}

/// A lean enum over the `AgentActivityContent` union.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = AgentActivityContent)]
#[serde(tag = "__typename")]
enum ContentRow {
    #[serde(rename(deserialize = "AgentActivityResponseContent"))]
    Response(ResponseRow),
    AgentActivityActionContent(ActionRow),
    #[serde(other)]
    Other,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = AgentActivity)]
struct ActivityRow {
    id: Option<String>,
    #[graphql(nested)]
    content: Option<ContentRow>,
}

#[test]
fn enum_over_union_deserializes() {
    assert_eq!(
        <ContentRow as GraphQLFields>::selection(),
        "__typename ... on AgentActivityResponseContent { body } \
         ... on AgentActivityActionContent { action result }"
    );
    assert_eq!(
        <ActivityRow as GraphQLFields>::selection(),
        format!("id content {{ {} }}", ContentRow::selection())
    );

    let response: ContentRow = serde_json::from_value(serde_json::json!({
        "__typename": "AgentActivityResponseContent",
        "body": "Done."
    }))
    .unwrap();
    assert!(
        matches!(&response, ContentRow::Response(r) if r.body.as_deref() == Some("Done.")),
        "{response:?}"
    );
    let action: ContentRow = serde_json::from_value(serde_json::json!({
        "__typename": "AgentActivityActionContent",
        "action": "Searching",
        "result": null
    }))
    .unwrap();
    assert!(
        matches!(&action, ContentRow::AgentActivityActionContent(a)
            if a.action.as_deref() == Some("Searching") && a.result.is_none()),
        "{action:?}"
    );
    // A member the enum doesn't list (the selection sends only its `__typename`).
    let thought: ContentRow = serde_json::from_value(serde_json::json!({
        "__typename": "AgentActivityThoughtContent"
    }))
    .unwrap();
    assert!(matches!(thought, ContentRow::Other), "{thought:?}");

    let activity: ActivityRow = serde_json::from_value(serde_json::json!({
        "id": "a-1",
        "content": { "__typename": "AgentActivityResponseContent", "body": "Hi" }
    }))
    .unwrap();
    assert_eq!(activity.id.as_deref(), Some("a-1"));
    assert!(
        matches!(activity.content, Some(ContentRow::Response(_))),
        "{activity:?}"
    );
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueFewLabels {
    identifier: Option<String>,
    #[graphql(nested, args(first = 3))]
    labels: Connection<LabelRow>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueNotification)]
#[allow(dead_code)]
struct IssueNotifWithLabels {
    id: String,
    #[graphql(nested)]
    issue: Option<IssueFewLabels>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
#[allow(dead_code)]
enum LabelledInbox {
    IssueNotification(IssueNotifWithLabels),
    #[serde(other)]
    Other,
}

/// A variant's lean type's nested arguments are declared and sent.
#[tokio::test]
async fn enum_forwards_nested_arguments() {
    let args = <LabelledInbox as GraphQLFields>::arguments();
    assert_eq!(args, <IssueNotifWithLabels as GraphQLFields>::arguments());
    assert_eq!(args.len(), 1, "{args:?}");

    let (server, client) = answering(serde_json::json!({ "data": { "notifications": {
        "nodes": [],
        "pageInfo": { "hasNextPage": false, "endCursor": null }
    } } }))
    .await;
    client
        .notifications::<LabelledInbox>()
        .send()
        .await
        .unwrap();
    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let var = nested_var(&body["variables"], "labels", "first");
    assert_eq!(body["variables"][&var], 3);
    assert!(header(query).contains(&format!("${var}: Int")), "{query}");
    assert!(
        query.contains(&format!(
            "... on IssueNotification {{ id issue {{ identifier labels(first: ${var}) {{ "
        )),
        "{query}"
    );
}

/// A variant whose lean type selects nothing.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = PostNotification)]
struct PostSeen {}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
#[allow(dead_code)]
enum KindsOnly {
    PostNotification(PostSeen),
    IssueNotification(IssueNotifRow),
    #[serde(other)]
    Other,
}

/// A variant with an empty selection gets no fragment (`... on X { }` isn't
/// GraphQL), and still deserializes from its tag alone.
#[test]
fn enum_variant_with_empty_selection_has_no_fragment() {
    assert_eq!(
        <KindsOnly as GraphQLFields>::selection(),
        "__typename ... on IssueNotification { id issue { identifier } }"
    );
    let post: KindsOnly =
        serde_json::from_value(serde_json::json!({ "__typename": "PostNotification" })).unwrap();
    assert!(matches!(post, KindsOnly::PostNotification(_)), "{post:?}");
    let project: KindsOnly =
        serde_json::from_value(serde_json::json!({ "__typename": "ProjectNotification" })).unwrap();
    assert!(matches!(project, KindsOnly::Other), "{project:?}");
}

// ── Nested fields are checked against the field's schema type (#216) ────────────
//
// The derive rebuilds a nested field's type with its leaf replaced by the leaf's
// full type, and checks it against the full type's field with `FieldCompatible`.
// These must compile (the wrong-type cases are in `tests/compile_fail/nested_*`)
// and select as before.

/// `Issue.parent` is `Option<Box<Issue>>`: a lean `Option<IssueRef>`,
/// `Option<Box<IssueRef>>` or bare `IssueRef` (full type `Issue`) all match.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct ParentAsOption {
    #[graphql(nested)]
    parent: Option<IssueRef>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct ParentAsOptionBox {
    #[graphql(nested)]
    parent: std::option::Option<std::boxed::Box<IssueRef>>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct ParentBare {
    #[graphql(nested)]
    parent: IssueRef,
}

#[test]
fn nested_check_accepts_option_box() {
    assert_eq!(
        <ParentAsOption as GraphQLFields>::selection(),
        "parent { id }"
    );
    assert_eq!(
        <ParentAsOptionBox as GraphQLFields>::selection(),
        "parent { id }"
    );
    assert_eq!(<ParentBare as GraphQLFields>::selection(), "parent { id }");
}

/// `IssueHistory.addedLabels` is `Option<Vec<IssueLabel>>`: `Option<Vec<LabelRow>>`
/// and `Vec<LabelRow>` (full type `IssueLabel`) match.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueHistory)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct HistoryLabels {
    #[graphql(nested)]
    added_labels: Option<Vec<LabelRow>>,
    #[graphql(nested)]
    removed_labels: Vec<LabelRow>,
}

#[test]
fn nested_check_accepts_vec_in_option() {
    assert_eq!(
        <HistoryLabels as GraphQLFields>::selection(),
        "addedLabels { name } removedLabels { name }"
    );
}

/// `Issue.labels` is `Option<IssueLabelConnection>`, the full type of
/// `Connection<LabelRow>`; `Issue.children` is `Option<IssueConnection>`.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueConnections {
    #[graphql(nested)]
    labels: Connection<LabelRow>,
    #[graphql(nested)]
    children: std::option::Option<lineark_sdk::Connection<IssueRef>>,
}

#[test]
fn nested_check_accepts_connection() {
    let page_info = "pageInfo { hasNextPage endCursor hasPreviousPage startCursor }";
    assert_eq!(
        <IssueConnections as GraphQLFields>::selection(),
        format!(
            "labels {{ nodes {{ name }} {page_info} }} children {{ nodes {{ id }} {page_info} }}"
        )
    );
}

/// `Box` is dropped before the check: `IssueHistory.actor` is an unboxed
/// `Option<User>`, and a lean type may box it anyway (codegen boxes a field only
/// to break a type cycle).
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[allow(dead_code)]
struct UserRef {
    id: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueHistory)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, clippy::vec_box)]
struct BoxedHistory {
    #[graphql(nested)]
    actor: Option<Box<UserRef>>,
    #[graphql(nested)]
    added_labels: Option<Vec<Box<LabelRow>>>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueHistory)]
#[allow(dead_code)]
struct BareBoxedActor {
    #[graphql(nested)]
    actor: Box<UserRef>,
}

#[test]
fn nested_check_accepts_box_on_unboxed_field() {
    assert_eq!(
        <BoxedHistory as GraphQLFields>::selection(),
        "actor { id } addedLabels { name }"
    );
    assert_eq!(
        <BareBoxedActor as GraphQLFields>::selection(),
        "actor { id }"
    );
}

// A lean type declared by `macro_rules!`: its `$t:ty` types arrive wrapped in
// invisible groups, which the derive sees through (a `Vec<IssueRef>` there for
// `Issue.parent` is refused: `tests/compile_fail/macro_nested_wrong_wrapper.rs`).
macro_rules! lean_issue {
    ($name:ident, $parent:ty, $on_field:ty) => {
        #[derive(Debug, serde::Deserialize, GraphQLFields)]
        #[graphql(full_type = Node)]
        #[allow(dead_code)]
        struct $name {
            #[graphql(nested, on = Issue)]
            parent: $parent,
            #[graphql(on = Issue)]
            identifier: $on_field,
        }
    };
}
lean_issue!(MacroIssue, Option<IssueRef>, Option<String>);
lean_issue!(MacroIssueBoxed, Option<Box<IssueRef>>, Option<String>);

#[test]
fn nested_check_sees_through_macro_types() {
    let expected = "... on Issue { parent { id } identifier }";
    assert_eq!(<MacroIssue as GraphQLFields>::selection(), expected);
    assert_eq!(<MacroIssueBoxed as GraphQLFields>::selection(), expected);
}

/// `NotificationEdge.node` is `Option<Notification>`, the full type of the enum
/// `Inbox`.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = NotificationEdge)]
#[allow(dead_code)]
struct InboxEdge {
    #[graphql(nested)]
    node: Option<Inbox>,
}

#[test]
fn nested_check_accepts_enum_over_interface() {
    assert_eq!(
        <InboxEdge as GraphQLFields>::selection(),
        format!("node {{ {} }}", <Inbox as GraphQLFields>::selection())
    );
}

/// The derive names every path it emits in full (`::lineark_sdk::GraphQLFields`,
/// `::std::string::String`, …): it works in a module that imports neither the
/// trait nor the prelude.
#[allow(dead_code)]
mod derive_without_imports {
    #![no_implicit_prelude]

    #[derive(::lineark_sdk::GraphQLFields, ::serde::Deserialize)]
    #[graphql(full_type = ::lineark_sdk::generated::types::IssueLabel)]
    pub struct Label {
        name: ::std::option::Option<::std::string::String>,
    }

    #[derive(::lineark_sdk::GraphQLFields, ::serde::Deserialize)]
    #[graphql(full_type = ::lineark_sdk::generated::types::Notification)]
    pub struct Row {
        id: ::std::option::Option<::std::string::String>,
        #[graphql(typename)]
        #[serde(rename = "__typename")]
        typename: ::std::option::Option<::std::string::String>,
        #[graphql(nested, on = ::lineark_sdk::generated::types::IssueNotification)]
        issue: ::std::option::Option<Labels>,
    }

    #[derive(::lineark_sdk::GraphQLFields, ::serde::Deserialize)]
    #[graphql(full_type = ::lineark_sdk::generated::types::Issue)]
    pub struct Labels {
        #[graphql(nested, args(first = 3))]
        labels: ::lineark_sdk::Connection<Label>,
    }

    #[derive(::lineark_sdk::GraphQLFields, ::serde::Deserialize)]
    #[graphql(full_type = ::lineark_sdk::generated::types::IssueNotification)]
    pub struct IssueNotif {
        id: ::std::option::Option<::std::string::String>,
    }

    #[derive(::lineark_sdk::GraphQLFields, ::serde::Deserialize)]
    #[graphql(full_type = ::lineark_sdk::generated::types::Notification)]
    #[serde(tag = "__typename")]
    pub enum Kinds {
        IssueNotification(IssueNotif),
        #[serde(other)]
        Other,
    }
}

#[test]
fn derive_needs_no_trait_import() {
    assert_eq!(
        <derive_without_imports::Label as GraphQLFields>::selection(),
        "name"
    );
    let labels = <derive_without_imports::Labels as GraphQLFields>::selection();
    assert!(labels.starts_with("labels(first: $labels_"), "{labels}");
    let row = <derive_without_imports::Row as GraphQLFields>::selection();
    assert_eq!(
        row,
        format!("id __typename ... on IssueNotification {{ issue {{ {labels} }} }}")
    );
    assert_eq!(
        <derive_without_imports::Kinds as GraphQLFields>::selection(),
        "__typename ... on IssueNotification { id }"
    );
}

// ── Generic lean types and transparent wrappers (#218) ──────────────────────────

/// "An issue with its comments", the comment row left to the caller. `C` pins its
/// full type, so the nested check runs in generic code. No `#[serde(bound)]`.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueWith<C: GraphQLFields<FullType = Comment>> {
    identifier: Option<String>,
    #[graphql(nested, args(first = 100))]
    comments: Connection<C>,
}

/// `IssueWith<CommentRow>` written out.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueWithCommentRows {
    identifier: Option<String>,
    #[graphql(nested, args(first = 100))]
    comments: Connection<CommentRow>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
#[allow(dead_code)]
struct CommentUrlRow {
    url: Option<String>,
}

/// `text` with each variable's hash (`comments_1a2b3c4d_first`) replaced by `H`:
/// a variable's name hashes the lean type that declares it.
fn unhashed(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let hash = bytes.get(i + 1..i + 9);
        if bytes[i] == b'_'
            && bytes.get(i + 9) == Some(&b'_')
            && hash.is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit))
        {
            out.push_str("_H_");
            i += 10;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

#[test]
fn generic_lean_type_selects_like_concrete() {
    // Compile-time: the generic struct's full type is the pinned one.
    fn issue<T: GraphQLFields<FullType = Issue>>() {}
    issue::<IssueWith<CommentRow>>();

    let generic = <IssueWith<CommentRow> as GraphQLFields>::selection();
    let concrete = <IssueWithCommentRows as GraphQLFields>::selection();
    assert!(generic.contains("comments(first: $comments_"), "{generic}");
    assert_eq!(unhashed(&generic), unhashed(&concrete));

    let generic = <IssueWith<CommentRow> as GraphQLFields>::arguments();
    let concrete = <IssueWithCommentRows as GraphQLFields>::arguments();
    let shape = |args: &[lineark_sdk::Argument]| -> Vec<(String, &'static str, Value)> {
        args.iter()
            .map(|a| (unhashed(&a.name), a.gql_type, a.value.clone()))
            .collect()
    };
    assert_eq!(shape(&generic), shape(&concrete));
    assert_eq!(generic[0].value, 100);

    // Another row type selects that row.
    let urls = <IssueWith<CommentUrlRow> as GraphQLFields>::selection();
    assert!(urls.contains("nodes { url }"), "{urls}");
}

/// One generic lean type twice in one tree, and a const parameter in `args(…)`.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssuePage<const N: i64> {
    #[graphql(nested, args(first = N))]
    comments: Connection<CommentRow>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueTree {
    #[graphql(nested)]
    parent: Option<Box<IssueWith<CommentRow>>>,
    #[graphql(nested)]
    children: Connection<IssueWith<CommentUrlRow>>,
    #[graphql(nested, field = "parent")]
    parent_page: Option<IssuePage<3>>,
    #[graphql(nested, field = "children")]
    child_pages: Connection<IssuePage<5>>,
}

#[test]
fn generic_lean_type_twice_in_one_tree() {
    // Each instantiation names its own variables: `IssuePage<3>` and
    // `IssuePage<5>` send different values for one field.
    let mut variables = serde_json::Map::new();
    let declared = lineark_sdk::field_selection::declare(
        <IssueTree as GraphQLFields>::arguments(),
        &mut variables,
    );
    assert_eq!(declared.len(), 4, "{declared:?}");
    let mut firsts: Vec<i64> = variables.values().map(|v| v.as_i64().unwrap()).collect();
    firsts.sort();
    assert_eq!(firsts, [3, 5, 100, 100]);
}

#[tokio::test]
async fn generic_lean_type_deserializes() {
    let (server, client) = answering(serde_json::json!({ "data": { "issue": {
        "identifier": "ENG-1",
        "comments": {
            "nodes": [{ "body": "first" }, { "body": "second" }],
            "pageInfo": { "hasNextPage": false, "endCursor": null }
        }
    } } }))
    .await;
    let issue = client
        .issue::<IssueWith<CommentRow>>("ENG-1".to_string())
        .await
        .unwrap();
    assert_eq!(issue.identifier.as_deref(), Some("ENG-1"));
    let bodies: Vec<_> = issue
        .comments
        .nodes
        .iter()
        .map(|c| c.body.as_deref().unwrap())
        .collect();
    assert_eq!(bodies, ["first", "second"]);

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let first = nested_var(&body["variables"], "comments", "first");
    assert!(header(query).contains(&format!("${first}: Int")), "{query}");
    assert_eq!(body["variables"][&first], 100);
}

/// A connection printed as its node array (the CLI's `Nodes<T>`).
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(transparent)]
struct Nodes<T>(Connection<T>);

/// The same with a named field, which needs `#[serde(transparent)]`.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(transparent)]
#[serde(transparent)]
struct NamedNodes<T> {
    inner: Connection<T>,
}

#[test]
fn transparent_delegates() {
    fn comments<T: GraphQLFields<FullType = CommentConnection>>() {}
    comments::<Nodes<CommentRow>>();
    comments::<NamedNodes<CommentRow>>();
    fn issues<T: GraphQLFields<FullType = IssueConnection>>() {}
    issues::<Nodes<ReadIssue>>();

    assert_eq!(
        <Nodes<ReadIssue> as GraphQLFields>::selection(),
        <Connection<ReadIssue> as GraphQLFields>::selection()
    );
    assert_eq!(
        <NamedNodes<ReadIssue> as GraphQLFields>::selection(),
        <Connection<ReadIssue> as GraphQLFields>::selection()
    );
    let args = <Nodes<ReadIssue> as GraphQLFields>::arguments();
    assert!(!args.is_empty());
    assert_eq!(args, <Connection<ReadIssue> as GraphQLFields>::arguments());
    assert_eq!(<NamedNodes<ReadIssue> as GraphQLFields>::arguments(), args);

    let json = serde_json::json!({
        "nodes": [{ "body": "hi" }],
        "pageInfo": { "hasNextPage": true, "endCursor": "c-1" }
    });
    let nodes: Nodes<CommentRow> = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(nodes.0.nodes[0].body.as_deref(), Some("hi"));
    assert!(nodes.0.page_info.has_next_page);
    let named: NamedNodes<CommentRow> = serde_json::from_value(json).unwrap();
    assert_eq!(named.inner.page_info.end_cursor.as_deref(), Some("c-1"));
}

/// A generic enum: the variant's parameter pins its full type.
#[allow(dead_code)]
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum InboxOf<I: GraphQLFields<FullType = IssueNotification>> {
    IssueNotification(I),
    #[serde(rename = "ProjectNotification")]
    Project(ProjectNotifRow),
    #[serde(other)]
    Other,
}

#[test]
fn generic_enum_selects_like_concrete() {
    assert_eq!(
        <InboxOf<IssueNotifRow> as GraphQLFields>::selection(),
        <Inbox as GraphQLFields>::selection()
    );
    let issue: InboxOf<IssueNotifRow> = serde_json::from_value(serde_json::json!({
        "__typename": "IssueNotification", "id": "n-1", "issue": null
    }))
    .unwrap();
    assert!(matches!(issue, InboxOf::IssueNotification(r) if r.id == "n-1"));
}

/// A pinned generic without `full_type` (no checks, but `Connection<C>` still
/// needs `C`'s full type).
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[allow(dead_code)]
struct CommentsOf<C: GraphQLFields<FullType = Comment>> {
    #[graphql(nested)]
    comments: Connection<C>,
}

#[test]
fn generic_lean_type_without_full_type() {
    assert_eq!(
        <CommentsOf<CommentRow> as GraphQLFields>::selection(),
        format!(
            "comments {{ {} }}",
            <Connection<CommentRow> as GraphQLFields>::selection()
        )
    );
}

/// A struct where clause naming `Self`: the derive's check functions (free
/// functions, which have no `Self`) get the struct's type in its place.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueWithSelfBound<C>
where
    Self: Sized,
    C: GraphQLFields<FullType = Comment>,
{
    #[graphql(nested)]
    comments: Connection<C>,
}

#[test]
fn generic_where_clause_may_name_self() {
    assert!(
        <IssueWithSelfBound<CommentRow> as GraphQLFields>::selection()
            .starts_with("comments { nodes { body } ")
    );
}

/// A variant holding another lean type built from the parameter: its checks are
/// deferred to the instantiation, and pass there.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(transparent)]
struct Wrapped<I>(I);

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
#[allow(dead_code)]
enum InboxWrapped<I: GraphQLFields<FullType = IssueNotification>> {
    IssueNotification(Wrapped<I>),
    #[serde(other)]
    Other,
}

#[test]
fn generic_enum_wrapped_variant_selects() {
    assert_eq!(
        <InboxWrapped<IssueNotifRow> as GraphQLFields>::selection(),
        format!(
            "__typename ... on IssueNotification {{ {} }}",
            <IssueNotifRow as GraphQLFields>::selection()
        )
    );
}

/// Const parameters and lifetimes in variants need no pin; their variants'
/// checks are deferred like a type parameter's.
#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectNotification)]
#[allow(dead_code)]
struct ProjectNotifOf<const N: i64> {
    id: String,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
#[allow(dead_code)]
enum InboxN<const N: i64> {
    ProjectNotification(ProjectNotifOf<N>),
    #[serde(other)]
    Other,
}

/// A lean type borrowing from the response (hand-written: no schema field has a
/// borrowed Rust type).
#[derive(Debug, serde::Deserialize)]
#[allow(dead_code)]
struct IssueNotifRef<'a> {
    id: &'a str,
}

impl GraphQLFields for IssueNotifRef<'_> {
    type FullType = IssueNotification;
    fn selection() -> String {
        "id".into()
    }
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
#[allow(dead_code)]
enum InboxRef<'a> {
    #[serde(borrow)]
    IssueNotification(IssueNotifRef<'a>),
    #[serde(other)]
    Other,
}

#[test]
fn generic_enum_const_and_lifetime_params() {
    assert_eq!(
        <InboxN<3> as GraphQLFields>::selection(),
        "__typename ... on ProjectNotification { id }"
    );
    let project: InboxN<3> = serde_json::from_value(serde_json::json!({
        "__typename": "ProjectNotification", "id": "n-2"
    }))
    .unwrap();
    assert!(matches!(project, InboxN::ProjectNotification(r) if r.id == "n-2"));
    assert_eq!(
        <InboxRef<'static> as GraphQLFields>::selection(),
        "__typename ... on IssueNotification { id }"
    );
}

// ── Pagination helpers: all() and pages() (#219) ────────────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct PagedIssue {
    id: String,
}

/// Answers `issues` by the `after` variable: no `after` is page 0, `cursor-<i>` is
/// page `i`. Every page's `endCursor` is `cursor-<i + 1>` (the last page's too, with
/// `hasNextPage: false`). Page `fail_at` answers HTTP 500.
struct PagedIssues {
    pages: Vec<Vec<&'static str>>,
    fail_at: Option<usize>,
}

impl wiremock::Respond for PagedIssues {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let index = match body["variables"]["after"].as_str() {
            None => 0,
            Some(cursor) => cursor.strip_prefix("cursor-").unwrap().parse().unwrap(),
        };
        if self.fail_at == Some(index) {
            return ResponseTemplate::new(500).set_body_string("Internal Server Error");
        }
        let nodes: Vec<Value> = self.pages[index]
            .iter()
            .map(|id| serde_json::json!({ "id": id }))
            .collect();
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "issues": {
                "nodes": nodes,
                "pageInfo": {
                    "hasNextPage": index + 1 < self.pages.len(),
                    "endCursor": format!("cursor-{}", index + 1),
                },
            } }
        }))
    }
}

async fn paged_server(pages: &[&[&'static str]], fail_at: Option<usize>) -> (MockServer, Client) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(PagedIssues {
            pages: pages.iter().map(|p| p.to_vec()).collect(),
            fail_at,
        })
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    (server, client)
}

/// The variables of every request the server received, in order.
async fn sent_variables(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["variables"].clone())
        .collect()
}

fn ids(nodes: &[PagedIssue]) -> Vec<&str> {
    nodes.iter().map(|n| n.id.as_str()).collect()
}

const SIX_IN_THREE: &[&[&str]] = &[&["a", "b"], &["c", "d"], &["e", "f"]];

#[tokio::test]
async fn all_follows_cursors_until_last_page() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    let collected = client.issues::<PagedIssue>().all(100).await.unwrap();
    assert_eq!(ids(&collected.nodes), ["a", "b", "c", "d", "e", "f"]);
    assert!(!collected.truncated);
    let afters: Vec<Value> = sent_variables(&server)
        .await
        .iter()
        .map(|v| v["after"].clone())
        .collect();
    assert_eq!(
        afters,
        [Value::Null, "cursor-1".into(), "cursor-2".into()],
        "the 2nd and 3rd requests send the previous endCursor"
    );
}

#[tokio::test]
async fn all_stops_at_cap_and_flags_truncation() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    let collected = client.issues::<PagedIssue>().all(3).await.unwrap();
    assert_eq!(ids(&collected.nodes), ["a", "b", "c"]);
    assert!(collected.truncated);
    assert_eq!(sent_variables(&server).await.len(), 2);
}

#[tokio::test]
async fn all_cap_at_a_page_boundary_with_more_pages_is_truncated() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    let collected = client.issues::<PagedIssue>().all(2).await.unwrap();
    assert_eq!(ids(&collected.nodes), ["a", "b"]);
    assert!(collected.truncated);
    assert_eq!(
        sent_variables(&server).await.len(),
        1,
        "no request past the cap"
    );
}

#[tokio::test]
async fn all_cap_equal_to_total_is_not_truncated() {
    let (server, client) = paged_server(&[&["a", "b"], &["c", "d"]], None).await;
    let collected = client.issues::<PagedIssue>().all(4).await.unwrap();
    assert_eq!(ids(&collected.nodes), ["a", "b", "c", "d"]);
    assert!(!collected.truncated);
    assert_eq!(sent_variables(&server).await.len(), 2);
}

#[tokio::test]
async fn all_cap_zero_sends_no_request() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    let collected = client.issues::<PagedIssue>().all(0).await.unwrap();
    assert!(collected.nodes.is_empty());
    assert!(!collected.truncated);
    assert!(sent_variables(&server).await.is_empty());
}

#[tokio::test]
async fn all_max_cap_reads_everything() {
    let (_server, client) = paged_server(SIX_IN_THREE, None).await;
    let collected = client.issues::<PagedIssue>().all(usize::MAX).await.unwrap();
    assert_eq!(collected.nodes.len(), 6);
    assert!(!collected.truncated);
}

#[tokio::test]
async fn all_uses_first_as_page_size() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    client
        .issues::<PagedIssue>()
        .first(7)
        .all(100)
        .await
        .unwrap();
    let sent = sent_variables(&server).await;
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|v| v["first"] == 7), "{sent:?}");

    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    client.issues::<PagedIssue>().all(100).await.unwrap();
    let sent = sent_variables(&server).await;
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|v| v.get("first").is_none()), "{sent:?}");
}

#[tokio::test]
async fn all_keeps_the_builder_arguments_on_every_page() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    client
        .issues::<PagedIssue>()
        .include_archived(true)
        .all(100)
        .await
        .unwrap();
    let sent = sent_variables(&server).await;
    assert!(
        sent.iter().all(|v| v["includeArchived"] == true),
        "{sent:?}"
    );
}

#[tokio::test]
async fn all_rejects_last_and_before() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    let last = client.issues::<PagedIssue>().last(5).all(10).await;
    assert!(
        matches!(&last, Err(lineark_sdk::LinearError::Internal(m)) if m.contains("last/before")),
        "{last:?}"
    );
    let before = client
        .issues::<PagedIssue>()
        .before("cursor-1")
        .all(10)
        .await;
    assert!(
        matches!(before, Err(lineark_sdk::LinearError::Internal(_))),
        "{before:?}"
    );
    let mut pages = client.issues::<PagedIssue>().last(5).pages();
    assert!(matches!(
        pages.next().await,
        Some(Err(lineark_sdk::LinearError::Internal(_)))
    ));
    assert!(pages.next().await.is_none());
    assert!(
        sent_variables(&server).await.is_empty(),
        "no request is sent"
    );
}

#[tokio::test]
async fn all_returns_the_first_error() {
    let (server, client) = paged_server(SIX_IN_THREE, Some(1)).await;
    let result = client.issues::<PagedIssue>().all(100).await;
    assert!(
        matches!(
            result,
            Err(lineark_sdk::LinearError::HttpError { status: 500, .. })
        ),
        "{result:?}"
    );
    assert_eq!(sent_variables(&server).await.len(), 2);
}

#[tokio::test]
async fn pages_resumes_from_builder_after() {
    let (server, client) = paged_server(SIX_IN_THREE, None).await;
    let mut pages = client.issues::<PagedIssue>().after("cursor-1").pages();
    let page = pages.next().await.unwrap().unwrap();
    assert_eq!(ids(&page.nodes), ["c", "d"]);
    let page = pages.next().await.unwrap().unwrap();
    assert_eq!(ids(&page.nodes), ["e", "f"]);
    assert!(pages.next().await.is_none(), "ends after the last page");
    assert!(pages.next().await.is_none(), "and stays ended");
    let afters: Vec<Value> = sent_variables(&server)
        .await
        .iter()
        .map(|v| v["after"].clone())
        .collect();
    assert_eq!(afters, [Value::from("cursor-1"), "cursor-2".into()]);
}

#[tokio::test]
async fn pages_is_fused_after_error() {
    // HTTP 500 is never retried (only 502/503/504 are, and the default is no retries).
    let (server, client) = paged_server(SIX_IN_THREE, Some(1)).await;
    let mut pages = client.issues::<PagedIssue>().first(2).pages();
    let first = pages.next().await.unwrap().unwrap();
    assert_eq!(ids(&first.nodes), ["a", "b"]);
    let second = pages.next().await;
    assert!(
        matches!(
            second,
            Some(Err(lineark_sdk::LinearError::HttpError { status: 500, .. }))
        ),
        "{second:?}"
    );
    assert!(pages.next().await.is_none());
    assert_eq!(
        sent_variables(&server).await.len(),
        2,
        "nothing after the error"
    );
}

#[test]
fn all_future_is_send() {
    fn assert_send<F: Send>(_: F) {}
    let client = Client::from_token("test-token").unwrap();
    assert_send(client.issues::<PagedIssue>().all(10));
    let mut pages = client.issues::<PagedIssue>().pages();
    assert_send(pages.next());
    assert_send(pages);
}

/// A server that answers every `issues` request with one node and the given page info.
async fn fixed_page_server(page_info: Value) -> (MockServer, Client) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "issues": { "nodes": [{ "id": "x" }], "pageInfo": page_info } }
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
async fn all_stops_when_linear_repeats_a_cursor() {
    let (server, client) =
        fixed_page_server(serde_json::json!({ "hasNextPage": true, "endCursor": "same" })).await;
    let err = client
        .issues::<PagedIssue>()
        .all(usize::MAX)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, lineark_sdk::LinearError::Internal(m) if m.contains("same endCursor")),
        "{err:?}"
    );
    // The first page hands out `same`; the second request sends it and gets it back.
    assert_eq!(sent_variables(&server).await.len(), 2);
}

#[tokio::test]
async fn all_refuses_has_next_page_without_cursor() {
    let (server, client) =
        fixed_page_server(serde_json::json!({ "hasNextPage": true, "endCursor": null })).await;
    let err = client.issues::<PagedIssue>().all(100).await.unwrap_err();
    assert!(
        matches!(&err, lineark_sdk::LinearError::Internal(m) if m.contains("without an endCursor")),
        "{err:?}"
    );
    assert_eq!(sent_variables(&server).await.len(), 1);
    // A cap the page already meets is fine: more existed, so it's truncated.
    let capped = client.issues::<PagedIssue>().all(1).await.unwrap();
    assert_eq!(ids(&capped.nodes), ["x"]);
    assert!(capped.truncated);
    // `pages()` returns the page, then the error once, then ends.
    let mut pages = client.issues::<PagedIssue>().pages();
    assert!(matches!(pages.next().await, Some(Ok(_))));
    assert!(matches!(pages.next().await, Some(Err(_))));
    assert!(pages.next().await.is_none());
}

// ── Connections inside a parent: history_of_issue (#220) ────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueHistory)]
struct HistoryRow {
    id: String,
}

fn history_page(ids: &[&str], next: Option<&str>) -> Value {
    let nodes: Vec<Value> = ids
        .iter()
        .map(|id| serde_json::json!({ "id": id }))
        .collect();
    serde_json::json!({ "data": { "issue": { "history": {
        "nodes": nodes,
        "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
    } } } })
}

#[tokio::test]
async fn history_of_issue_sends_id_and_field_args() {
    let (server, client) = answering(history_page(&["h1"], None)).await;
    client
        .history_of_issue::<HistoryRow>("ENG-1")
        .first(100)
        .after("c-1")
        .send()
        .await
        .unwrap();
    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    // The field's arguments, in schema order, under their own names.
    assert!(
        query.contains("issue(id: $id) { history(after: $after, first: $first) {"),
        "{query}"
    );
    assert!(
        query.starts_with("query HistoryOfIssue_HistoryRow("),
        "{query}"
    );
    assert_eq!(body["operationName"], "HistoryOfIssue_HistoryRow");
    let head = header(query);
    for decl in ["$id: String!", "$first: Int", "$after: String"] {
        assert!(head.contains(decl), "missing {decl}: {query}");
    }
    assert_eq!(
        body["variables"],
        serde_json::json!({ "id": "ENG-1", "first": 100, "after": "c-1" })
    );
}

#[tokio::test]
async fn history_of_issue_unset_args_are_not_sent() {
    let (server, client) = answering(history_page(&[], None)).await;
    client
        .history_of_issue::<HistoryRow>("ENG-1")
        .send()
        .await
        .unwrap();
    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    assert_eq!(header(query), "$id: String!", "{query}");
    assert!(
        query.contains("issue(id: $id) { history { nodes { id } pageInfo {"),
        "{query}"
    );
    assert_eq!(body["variables"], serde_json::json!({ "id": "ENG-1" }));
}

#[tokio::test]
async fn history_of_issue_reads_two_level_path() {
    let (_server, client) = answering(history_page(&["h1", "h2"], Some("c-2"))).await;
    let page = client
        .history_of_issue::<HistoryRow>("ENG-1")
        .send()
        .await
        .unwrap();
    let ids: Vec<&str> = page.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["h1", "h2"]);
    assert!(page.page_info.has_next_page);
    assert_eq!(page.page_info.end_cursor.as_deref(), Some("c-2"));
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueHistory)]
#[allow(dead_code)]
struct HistoryWithIssueLabels {
    id: String,
    #[graphql(nested)]
    issue: Option<IssueLabelsFirst>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct IssueLabelsFirst {
    #[graphql(nested, args(first = 250))]
    labels: Option<Connection<LabelRow>>,
}

#[tokio::test]
async fn history_of_issue_declares_node_nested_args() {
    let (server, client) = answering(history_page(&[], None)).await;
    client
        .history_of_issue::<HistoryWithIssueLabels>("ENG-1")
        .first(10)
        .send()
        .await
        .unwrap();
    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = &body["variables"];
    let labels_first = nested_var(vars, "labels", "first");
    let head = header(query);
    assert!(head.starts_with("$id: String!"), "{query}");
    assert!(head.contains("$first: Int"), "{query}");
    assert!(head.contains(&format!("${labels_first}: Int")), "{query}");
    assert!(
        query.contains(&format!("labels(first: ${labels_first}) {{")),
        "{query}"
    );
    assert_eq!(vars["id"], "ENG-1");
    assert_eq!(vars["first"], 10);
    assert_eq!(vars[&labels_first], 250);
    assert_eq!(vars.as_object().unwrap().len(), 3, "{vars}");
}

/// Answers `issue { history }` by the `after` variable, like [`PagedIssues`].
struct PagedHistory(Vec<Vec<&'static str>>);

impl wiremock::Respond for PagedHistory {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let index: usize = match body["variables"]["after"].as_str() {
            None => 0,
            Some(cursor) => cursor.strip_prefix("cursor-").unwrap().parse().unwrap(),
        };
        let next = format!("cursor-{}", index + 1);
        let more = index + 1 < self.0.len();
        ResponseTemplate::new(200)
            .set_body_json(history_page(&self.0[index], more.then_some(&next)))
    }
}

#[tokio::test]
async fn history_of_issue_all_follows_cursors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(PagedHistory(vec![vec!["h1", "h2"], vec!["h3"]]))
        .mount(&server)
        .await;
    let client = Client::from_token("test-token")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    let collected = client
        .history_of_issue::<HistoryRow>("ENG-1")
        .first(2)
        .all(10)
        .await
        .unwrap();
    let ids: Vec<&str> = collected.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["h1", "h2", "h3"]);
    assert!(!collected.truncated);
    let sent = sent_variables(&server).await;
    assert_eq!(
        sent,
        [
            serde_json::json!({ "id": "ENG-1", "first": 2 }),
            serde_json::json!({ "id": "ENG-1", "first": 2, "after": "cursor-1" }),
        ]
    );
}

// ── Every root operation is generated (#221) ────────────────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Reaction)]
struct ReactionRow {
    id: String,
    emoji: String,
}

#[tokio::test]
async fn reaction_create_sends_input() {
    use lineark_sdk::generated::inputs::ReactionCreateInput;

    let (server, client) = answering(serde_json::json!({ "data": { "reactionCreate": {
        "success": true, "reaction": { "id": "r-1", "emoji": "eyes" }
    } } }))
    .await;
    let input = ReactionCreateInput {
        emoji: "eyes".to_string(),
        comment_id: "c-1".to_string().into(),
        ..Default::default()
    };
    let reaction = client.reaction_create::<ReactionRow>(input).await.unwrap();
    assert_eq!(reaction.id, "r-1");
    assert_eq!(reaction.emoji, "eyes");
    let body = sent_body(&server).await;
    assert_eq!(body["variables"]["input"]["emoji"], "eyes");
    assert_eq!(body["variables"]["input"]["commentId"], "c-1");
    assert!(
        body["variables"]["input"].get("issueId").is_none(),
        "{body}"
    );
    let query = body["query"].as_str().unwrap();
    assert!(
        query.starts_with("mutation ReactionCreate_ReactionRow($input: ReactionCreateInput!)"),
        "{query}"
    );
    assert!(
        query.contains("reactionCreate(input: $input) { success reaction { id emoji } }"),
        "{query}"
    );
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Attachment)]
struct AttachmentRow {
    id: String,
    url: String,
}

#[tokio::test]
async fn attachment_link_url_sends_url_and_issue_id() {
    let (server, client) = answering(serde_json::json!({ "data": { "attachmentLinkURL": {
        "success": true, "attachment": { "id": "a-1", "url": "https://example.com/pr/1" }
    } } }))
    .await;
    let attachment = client
        .attachment_link_url::<AttachmentRow>("https://example.com/pr/1", "ENG-1")
        .title("PR #1")
        .send()
        .await
        .unwrap();
    assert_eq!(attachment.id, "a-1");
    assert_eq!(attachment.url, "https://example.com/pr/1");
    let body = sent_body(&server).await;
    assert_eq!(
        body["variables"],
        serde_json::json!({ "url": "https://example.com/pr/1", "issueId": "ENG-1", "title": "PR #1" })
    );
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("$url: String!"), "{query}");
    assert!(query.contains("$issueId: String!"), "{query}");
    assert!(
        query.contains("attachmentLinkURL(") && query.contains("url: $url"),
        "{query}"
    );
    assert!(
        query.contains("{ success attachment { id url } }"),
        "{query}"
    );
    assert_eq!(body["operationName"], "AttachmentLinkURL_AttachmentRow");
}

#[tokio::test]
async fn attachments_for_url_is_a_connection() {
    let (server, client) = answering(serde_json::json!({ "data": { "attachmentsForURL": {
        "nodes": [{ "id": "a-1", "url": "https://example.com/pr/1" }],
        "pageInfo": { "hasNextPage": false, "endCursor": null }
    } } }))
    .await;
    let page = client
        .attachments_for_url::<AttachmentRow>("https://example.com/pr/1")
        .first(5)
        .send()
        .await
        .unwrap();
    assert_eq!(page.nodes.len(), 1);
    assert_eq!(page.nodes[0].id, "a-1");
    assert!(!page.page_info.has_next_page);
    let body = sent_body(&server).await;
    assert_eq!(body["variables"]["url"], "https://example.com/pr/1");
    assert_eq!(body["variables"]["first"], 5);
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("{ nodes { id url } pageInfo {"), "{query}");
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectUpdate)]
struct ProjectUpdateRow {
    id: String,
    body: String,
}

/// The `projectUpdate` query, renamed so it doesn't collide with the mutation.
#[tokio::test]
async fn project_update_by_id_sends_id() {
    let (server, client) = answering(serde_json::json!({ "data": { "projectUpdate": {
        "id": "pu-1", "body": "On track."
    } } }))
    .await;
    let update = client
        .project_update_by_id::<ProjectUpdateRow>("pu-1")
        .send()
        .await
        .unwrap();
    assert_eq!(update.id, "pu-1");
    assert_eq!(update.body, "On track.");
    let body = sent_body(&server).await;
    assert_eq!(body["variables"], serde_json::json!({ "id": "pu-1" }));
    let query = body["query"].as_str().unwrap();
    assert!(
        query.starts_with("query ProjectUpdate_ProjectUpdateRow("),
        "{query}"
    );
    assert!(
        query.contains("projectUpdate(projectId: $projectId, id: $id) { id body }"),
        "{query}"
    );
    assert!(query.contains("{ id body }"), "{query}");
}

/// A mutation whose payload's entity is an interface (`notification: Notification!`).
#[tokio::test]
async fn notification_archive_selects_notification() {
    let (server, client) = answering(serde_json::json!({ "data": { "notificationArchive": {
        "success": true, "entity": { "id": "n-1", "kind": "issueMention" }
    } } }))
    .await;
    let n = client
        .notification_archive::<NotificationKind>("n-1".to_string())
        .await
        .unwrap();
    assert_eq!(n.id, "n-1");
    assert_eq!(n.kind.as_deref(), Some("issueMention"));
    let body = sent_body(&server).await;
    assert_eq!(body["variables"], serde_json::json!({ "id": "n-1" }));
    let query = body["query"].as_str().unwrap();
    assert!(
        query.contains("notificationArchive(id: $id) { success entity { id kind: type } }"),
        "{query}"
    );
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = RateLimitPayload)]
struct RateLimitRow {
    kind: String,
}

/// A `*Payload` without `nodes` and `pageInfo` is a plain object, not a connection.
#[tokio::test]
async fn rate_limit_status_is_not_a_connection() {
    let (server, client) = answering(serde_json::json!({ "data": { "rateLimitStatus": {
        "kind": "api key"
    } } }))
    .await;
    let status = client.rate_limit_status::<RateLimitRow>().await.unwrap();
    assert_eq!(status.kind, "api key");
    let query = sent_query(&server).await;
    assert!(query.contains("rateLimitStatus { kind }"), "{query}");
    assert!(!query.contains("nodes"), "{query}");
    assert!(!query.contains("pageInfo"), "{query}");
}

// ── Single requests: pinned bodies ──────────────────────────────────────────────
//
// Every generated operation is a request value rendered by `Operation::render`
// (#222). Sent alone, it sends the exact body (query text, variables, operation
// name) it sent as an `async fn`: these bodies were captured before that change.

mod pins {
    use super::*;
    use lineark_sdk::generated::inputs::{IssueCreateInput, IssueUpdateInput};

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = IssueLabel)]
    #[allow(dead_code)]
    pub struct PinLabel {
        name: Option<String>,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Issue)]
    #[allow(dead_code)]
    pub struct PinIssue {
        id: Option<String>,
        #[graphql(nested, args(first = 10))]
        labels: Connection<PinLabel>,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = User)]
    #[allow(dead_code)]
    pub struct PinUser {
        id: String,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Team)]
    #[allow(dead_code)]
    pub struct PinTeam {
        key: String,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Template)]
    #[allow(dead_code)]
    pub struct PinTemplate {
        name: String,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = IssueHistory)]
    #[allow(dead_code)]
    pub struct PinHistory {
        id: String,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = Notification)]
    #[allow(dead_code)]
    pub struct PinNotification {
        id: String,
    }

    #[derive(Debug, serde::Deserialize, GraphQLFields)]
    #[graphql(full_type = UploadFile)]
    #[allow(dead_code)]
    pub struct PinUpload {
        #[serde(rename = "assetUrl")]
        asset_url: Option<String>,
    }

    /// Send every representative operation once (results ignored) and return the
    /// raw request bodies.
    pub async fn bodies() -> Vec<String> {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "data": null })),
            )
            .mount(&server)
            .await;
        let c = Client::from_token("t")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let _ = c.issue::<PinIssue>("ENG-1".to_string()).await;
        let _ = c.whoami::<PinUser>().await;
        let _ = c
            .issue_vcs_branch_search::<PinIssue>("br".to_string())
            .await;
        let _ = c.templates::<PinTemplate>().await;
        let _ = c.teams::<PinTeam>().first(3).after("cur").send().await;
        let _ = c
            .issues::<PinIssue>()
            .first(5)
            .include_archived(true)
            .send()
            .await;
        let _ = c
            .search_issues::<IssueSearchResult>("term")
            .first(2)
            .send()
            .await;
        let _ = c
            .history_of_issue::<PinHistory>("ENG-1")
            .first(2)
            .send()
            .await;
        let _ = c.history_of_issue::<PinHistory>("ENG-1").send().await;
        let _ = c.issue_unarchive::<PinIssue>("i1".to_string()).await;
        let input = IssueCreateInput {
            title: Some("New".to_string()).into(),
            team_id: "t-1".to_string(),
            ..Default::default()
        };
        let _ = c.issue_create::<PinIssue>(input).await;
        let _ = c.comment_delete("c1".to_string()).await;
        let _ = c.organization_delete_challenge().await;
        let _ = c
            .issue_delete::<PinIssue>("i1")
            .permanently_delete(true)
            .send()
            .await;
        let _ = c.team_membership_delete("m1").send().await;
        let _ = c
            .notification_archive::<PinNotification>("n1".to_string())
            .await;
        let _ = c
            .issue_batch_update::<PinIssue>(IssueUpdateInput::default(), vec!["a".into()])
            .await;
        let _ = c
            .file_upload::<PinUpload>(10, "image/png", "a.png")
            .make_public(true)
            .send()
            .await;
        let named = c.with_operation_name("Poll");
        let _ = named.issue::<PinIssue>("ENG-2".to_string()).await;
        let _ = named.comment_delete("c2".to_string()).await;
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| String::from_utf8(r.body.clone()).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn single_requests_send_pinned_bodies() {
    let bodies = pins::bodies().await;
    let expected: &[&str] = &[
        r##"{"operationName":"Issue_PinIssue","query":"query Issue_PinIssue($id: String!, $labels_aa4ad321_first: Int) { issue(id: $id) { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } }","variables":{"id":"ENG-1","labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"Viewer_PinUser","query":"query Viewer_PinUser { viewer { id } }","variables":{}}"##,
        r##"{"operationName":"IssueVcsBranchSearch_PinIssue","query":"query IssueVcsBranchSearch_PinIssue($branchName: String!, $labels_aa4ad321_first: Int) { issueVcsBranchSearch(branchName: $branchName) { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } }","variables":{"branchName":"br","labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"Templates_PinTemplate","query":"query Templates_PinTemplate { templates { name } }","variables":{}}"##,
        r##"{"operationName":"Teams_PinTeam","query":"query Teams_PinTeam($filter: TeamFilter, $before: String, $after: String, $first: Int, $last: Int, $includeArchived: Boolean, $orderBy: PaginationOrderBy) { teams(filter: $filter, before: $before, after: $after, first: $first, last: $last, includeArchived: $includeArchived, orderBy: $orderBy) { nodes { key } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } }","variables":{"after":"cur","first":3}}"##,
        r##"{"operationName":"Issues_PinIssue","query":"query Issues_PinIssue($filter: IssueFilter, $before: String, $after: String, $first: Int, $last: Int, $includeArchived: Boolean, $orderBy: PaginationOrderBy, $sort: [IssueSortInput!], $labels_aa4ad321_first: Int) { issues(filter: $filter, before: $before, after: $after, first: $first, last: $last, includeArchived: $includeArchived, orderBy: $orderBy, sort: $sort) { nodes { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } }","variables":{"first":5,"includeArchived":true,"labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"SearchIssues_IssueSearchResult","query":"query SearchIssues_IssueSearchResult($filter: IssueFilter, $before: String, $after: String, $first: Int, $last: Int, $includeArchived: Boolean, $orderBy: PaginationOrderBy, $term: String!, $includeComments: Boolean, $teamId: String) { searchIssues(filter: $filter, before: $before, after: $after, first: $first, last: $last, includeArchived: $includeArchived, orderBy: $orderBy, term: $term, includeComments: $includeComments, teamId: $teamId) { nodes { id createdAt updatedAt archivedAt number title priority estimate boardOrder sortOrder prioritySortOrder startedAt completedAt startedTriageAt triagedAt canceledAt autoClosedAt autoArchivedAt dueDate slaStartedAt slaMediumRiskAt slaHighRiskAt slaBreachesAt slaType addedToProjectAt addedToCycleAt addedToTeamAt trashed snoozedUntilAt labelIds previousIdentifiers subIssueSortOrder reactionData priorityLabel integrationSourceType inheritsSharedAccess identifier url branchName customerTicketCount description metadata } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } }","variables":{"first":2,"term":"term"}}"##,
        r##"{"operationName":"HistoryOfIssue_PinHistory","query":"query HistoryOfIssue_PinHistory($id: String!, $first: Int) { issue(id: $id) { history(first: $first) { nodes { id } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } }","variables":{"first":2,"id":"ENG-1"}}"##,
        r##"{"operationName":"HistoryOfIssue_PinHistory","query":"query HistoryOfIssue_PinHistory($id: String!) { issue(id: $id) { history { nodes { id } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } }","variables":{"id":"ENG-1"}}"##,
        r##"{"operationName":"IssueUnarchive_PinIssue","query":"mutation IssueUnarchive_PinIssue($id: String!, $labels_aa4ad321_first: Int) { issueUnarchive(id: $id) { success entity { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } } }","variables":{"id":"i1","labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"IssueCreate_PinIssue","query":"mutation IssueCreate_PinIssue($input: IssueCreateInput!, $labels_aa4ad321_first: Int) { issueCreate(input: $input) { success issue { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } } }","variables":{"input":{"teamId":"t-1","title":"New"},"labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"CommentDelete","query":"mutation CommentDelete($id: String!) { commentDelete(id: $id) { lastSyncId success entityId } }","variables":{"id":"c1"}}"##,
        r##"{"operationName":"OrganizationDeleteChallenge","query":"mutation OrganizationDeleteChallenge { organizationDeleteChallenge { success } }","variables":{}}"##,
        r##"{"operationName":"IssueDelete_PinIssue","query":"mutation IssueDelete_PinIssue($permanentlyDelete: Boolean, $id: String!, $labels_aa4ad321_first: Int) { issueDelete(permanentlyDelete: $permanentlyDelete, id: $id) { success entity { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } } }","variables":{"id":"i1","labels_aa4ad321_first":10,"permanentlyDelete":true}}"##,
        r##"{"operationName":"TeamMembershipDelete","query":"mutation TeamMembershipDelete($alsoLeaveParentTeams: Boolean, $id: String!) { teamMembershipDelete(alsoLeaveParentTeams: $alsoLeaveParentTeams, id: $id) { lastSyncId success entityId } }","variables":{"id":"m1"}}"##,
        r##"{"operationName":"NotificationArchive_PinNotification","query":"mutation NotificationArchive_PinNotification($id: String!) { notificationArchive(id: $id) { success entity { id } } }","variables":{"id":"n1"}}"##,
        r##"{"operationName":"IssueBatchUpdate_PinIssue","query":"mutation IssueBatchUpdate_PinIssue($input: IssueUpdateInput!, $ids: [UUID!]!, $labels_aa4ad321_first: Int) { issueBatchUpdate(input: $input, ids: $ids) { success issues { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } } }","variables":{"ids":["a"],"input":{},"labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"FileUpload_PinUpload","query":"mutation FileUpload_PinUpload($metaData: JSON, $makePublic: Boolean, $size: Int!, $contentType: String!, $filename: String!) { fileUpload(metaData: $metaData, makePublic: $makePublic, size: $size, contentType: $contentType, filename: $filename) { success uploadFile { assetUrl } } }","variables":{"contentType":"image/png","filename":"a.png","makePublic":true,"size":10}}"##,
        r##"{"operationName":"Poll","query":"query Poll($id: String!, $labels_aa4ad321_first: Int) { issue(id: $id) { id labels(first: $labels_aa4ad321_first) { nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor } } } }","variables":{"id":"ENG-2","labels_aa4ad321_first":10}}"##,
        r##"{"operationName":"Poll","query":"mutation Poll($id: String!) { commentDelete(id: $id) { lastSyncId success entityId } }","variables":{"id":"c2"}}"##,
    ];
    assert_eq!(bodies.len(), expected.len());
    for (sent, pinned) in bodies.iter().zip(expected) {
        assert_eq!(sent, pinned);
    }
}

// ── Batches (#222) ──────────────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
struct BatchMe {
    id: String,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct BatchIssue {
    id: String,
    title: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
struct BatchTeam {
    key: String,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = IssueLabel)]
#[allow(dead_code)]
struct BatchLabel {
    name: Option<String>,
}

#[derive(Debug, serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[allow(dead_code)]
struct BatchIssueWithLabels {
    id: String,
    #[graphql(nested, args(first = 7))]
    labels: Connection<BatchLabel>,
}

fn batch_issue(id: &str) -> Value {
    serde_json::json!({ "id": id, "title": format!("Title {id}") })
}

#[tokio::test]
async fn batch_sends_one_request_with_aliases() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "q0": { "id": "me" },
        "q1": batch_issue("ENG-1"),
        "q2": batch_issue("ENG-2"),
    } }))
    .await;
    let mut batch = client.query_batch();
    let me = batch.add(client.whoami::<BatchMe>());
    let a = batch.add(client.issue::<BatchIssue>("ENG-1".to_string()));
    let b = batch.add(client.issue::<BatchIssue>("ENG-2".to_string()));
    assert_eq!(batch.len(), 3);
    let mut out = batch.send().await.unwrap();
    assert_eq!(out.take(me).unwrap().id, "me");
    assert_eq!(out.take(a).unwrap().id, "ENG-1");
    assert_eq!(out.take(b).unwrap().id, "ENG-2");

    let body = sent_body(&server).await; // exactly one request
    assert_eq!(body["operationName"], "Batch");
    assert_eq!(
        body["query"],
        "query Batch($q1_id: String!, $q2_id: String!) { \
         q0: viewer { id } \
         q1: issue(id: $q1_id) { id title } \
         q2: issue(id: $q2_id) { id title } }"
    );
    assert_eq!(
        body["variables"],
        serde_json::json!({ "q1_id": "ENG-1", "q2_id": "ENG-2" })
    );
}

#[tokio::test]
async fn batch_is_named_by_with_operation_name() {
    let (server, client) = answering(serde_json::json!({ "data": { "q0": { "id": "me" } } })).await;
    let named = client.with_operation_name("Poll");
    let mut batch = named.query_batch();
    let me = batch.add(client.whoami::<BatchMe>());
    batch.send().await.unwrap().take(me).unwrap();
    let body = sent_body(&server).await;
    assert_eq!(body["operationName"], "Poll");
    assert!(
        body["query"].as_str().unwrap().starts_with("query Poll {"),
        "{body}"
    );
}

#[tokio::test]
async fn batch_take_decodes_each_part() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "q0": { "nodes": [{ "key": "ENG" }, { "key": "OPS" }],
                "pageInfo": { "hasNextPage": true, "endCursor": "c2" } },
        "q1": null,
        "q2": { "nodes": [batch_issue("ENG-3")],
                "pageInfo": { "hasNextPage": false, "endCursor": null } },
    } }))
    .await;
    let mut batch = client.query_batch();
    let teams = batch.add(client.teams::<BatchTeam>().first(2));
    let branch = batch.add(client.issue_vcs_branch_search::<BatchIssue>("nope".to_string()));
    let figma = batch.add(
        client
            .issue_figma_file_key_search::<BatchIssue>("key")
            .first(1),
    );
    let mut out = batch.send().await.unwrap();

    let teams: Connection<BatchTeam> = out.take(teams).unwrap();
    let keys: Vec<&str> = teams.nodes.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(keys, ["ENG", "OPS"]);
    assert!(teams.page_info.has_next_page);
    let branch: Option<BatchIssue> = out.take(branch).unwrap();
    assert!(branch.is_none());
    let figma: Connection<BatchIssue> = out.take(figma).unwrap();
    assert_eq!(figma.nodes[0].title.as_deref(), Some("Title ENG-3"));

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    assert!(
        query.contains("q0: teams(filter: $q0_filter, before: $q0_before, after: $q0_after, first: $q0_first, "),
        "{query}"
    );
    assert!(
        query.contains("q1: issueVcsBranchSearch(branchName: $q1_branchName) { id title }"),
        "{query}"
    );
    assert_eq!(body["variables"]["q0_first"], 2);
    assert_eq!(body["variables"]["q1_branchName"], "nope");
    assert_eq!(body["variables"]["q2_fileKey"], "key");
    // Unset optional arguments are declared and not sent.
    assert!(header(query).contains("$q0_after: String"), "{query}");
    assert!(body["variables"].get("q0_after").is_none());
}

#[tokio::test]
async fn batch_nested_builder_part_wraps_its_root() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "q0": { "id": "me" },
        "q1": { "history": history_page(&["h1", "h2"], Some("c2"))["data"]["issue"]["history"] },
    } }))
    .await;
    let mut batch = client.query_batch();
    let me = batch.add(client.whoami::<BatchMe>());
    let history = batch.add(client.history_of_issue::<HistoryRow>("ENG-1").first(2));
    let mut out = batch.send().await.unwrap();
    assert_eq!(out.take(me).unwrap().id, "me");
    let history = out.take(history).unwrap();
    let ids: Vec<&str> = history.nodes.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, ["h1", "h2"]);
    assert_eq!(history.page_info.end_cursor.as_deref(), Some("c2"));

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    assert!(
        query.contains("q1: issue(id: $q1_id) { history(first: $q1_first) { nodes {"),
        "{query}"
    );
    assert_eq!(
        body["variables"],
        serde_json::json!({ "q1_id": "ENG-1", "q1_first": 2 })
    );
}

#[tokio::test]
async fn batch_shares_nested_argument_variables() {
    let issue = serde_json::json!({ "id": "ENG-1", "labels": { "nodes": [],
        "pageInfo": { "hasNextPage": false, "endCursor": null } } });
    let (server, client) =
        answering(serde_json::json!({ "data": { "q0": issue.clone(), "q1": issue } })).await;
    let mut batch = client.query_batch();
    let a = batch.add(client.issue::<BatchIssueWithLabels>("ENG-1".to_string()));
    let b = batch.add(client.issue::<BatchIssueWithLabels>("ENG-2".to_string()));
    let mut out = batch.send().await.unwrap();
    out.take(a).unwrap();
    out.take(b).unwrap();

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    let vars = &body["variables"];
    let first = nested_var(vars, "labels", "first");
    assert_eq!(vars[&first], 7);
    assert_eq!(
        header(query).matches(&format!("${first}: Int")).count(),
        1,
        "{query}"
    );
    assert_eq!(
        query.matches(&format!("labels(first: ${first})")).count(),
        2,
        "{query}"
    );
    assert!(header(query).starts_with("$q0_id: String!, "), "{query}");
    assert_eq!(vars.as_object().unwrap().len(), 3, "{vars}");
}

#[tokio::test]
async fn batch_part_error_by_path() {
    // A nested field of q2 failed: Linear nulls that field, `data` stays.
    let (_server, client) = answering(serde_json::json!({
        "data": { "q0": { "id": "me" }, "q1": batch_issue("ENG-1"),
                  "q2": { "id": "ENG-2", "title": null } },
        "errors": [{ "message": "title failed", "path": ["q2", "title"],
                     "extensions": { "code": "INTERNAL_ERROR" } }]
    }))
    .await;
    let mut batch = client.query_batch();
    let me = batch.add(client.whoami::<BatchMe>());
    let ok = batch.add(client.issue::<BatchIssue>("ENG-1".to_string()));
    let partial = batch.add(client.issue::<BatchIssue>("ENG-2".to_string()));
    let mut out = batch.send().await.unwrap();

    assert_eq!(out.take(me).unwrap().id, "me");
    assert_eq!(out.take(ok).unwrap().id, "ENG-1");
    let err = out.take(partial).unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::GraphQL { status: 200, .. }),
        "{err:?}"
    );
    assert_eq!(err.graphql_errors().len(), 1);
    assert_eq!(err.graphql_errors()[0].message, "title failed");
    assert_eq!(err.code(), Some("INTERNAL_ERROR"));
    let issue = err.partial_data::<BatchIssue>().unwrap().unwrap();
    assert_eq!(issue.id, "ENG-2");
    assert_eq!(issue.title, None);
}

/// Linear's root fields are non-null: an error on one part's root nulls the whole
/// `data`. The failing part gets its error, the others say why they're missing.
#[tokio::test]
async fn batch_null_data_routes_errors_to_parts() {
    let (_server, client) = answering(serde_json::json!({
        "data": null,
        "errors": [{ "message": "Entity not found: Issue", "path": ["q1"],
                     "extensions": { "code": "INPUT_ERROR" } }]
    }))
    .await;
    let mut batch = client.query_batch();
    let me = batch.add(client.whoami::<BatchMe>());
    let missing = batch.add(client.issue::<BatchIssue>("NOPE-1".to_string()));
    let mut out = batch.send().await.unwrap();

    let err = out.take(missing).unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::GraphQL { status: 200, .. }),
        "{err:?}"
    );
    assert!(err.is_not_found(), "{err}");
    assert_eq!(err.code(), Some("INPUT_ERROR"));
    assert!(err.partial_data::<BatchIssue>().is_none());

    match out.take(me).unwrap_err() {
        lineark_sdk::LinearError::MissingData(message) => assert_eq!(
            message,
            "'q0' not returned: the response's data was nulled by an error in q1"
        ),
        other => panic!("expected MissingData, got {other:?}"),
    }
}

/// An entity one part can't access is that part's `Forbidden`, with the response's
/// real status, not the whole batch's (and no credential renewal).
#[tokio::test]
async fn batch_forbidden_part_is_the_parts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "data": null,
            "errors": [{ "message": "You don't have access to this team", "path": ["q0"],
                         "extensions": { "code": "FORBIDDEN" } }]
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("t")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap()
        .with_max_retries(3);
    let mut batch = client.query_batch();
    let team = batch.add(client.team::<BatchTeam>("t-1".to_string()));
    let me = batch.add(client.whoami::<BatchMe>());
    let mut out = batch.send().await.unwrap();
    match out.take(team).unwrap_err() {
        err @ lineark_sdk::LinearError::Forbidden { .. } => {
            assert_eq!(
                err.graphql_errors()[0].message,
                "You don't have access to this team"
            );
        }
        other => panic!("expected Forbidden, got {other:?}"),
    }
    assert!(matches!(
        out.take(me).unwrap_err(),
        lineark_sdk::LinearError::MissingData(_)
    ));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // The status `take` reports is the response's.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "data": null,
            "errors": [{ "message": "Argument Validation Error", "path": ["q0"] }]
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("t")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    let mut batch = client.query_batch();
    let team = batch.add(client.team::<BatchTeam>("t-1".to_string()));
    let err = batch.send().await.unwrap().take(team).unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::GraphQL { status: 400, .. }),
        "{err:?}"
    );

    // Without a part's path, FORBIDDEN is the whole request's.
    let (_server, client) = answering(serde_json::json!({
        "data": null,
        "errors": [{ "message": "Forbidden", "extensions": { "code": "FORBIDDEN" } }]
    }))
    .await;
    let mut batch = client.query_batch();
    batch.add(client.whoami::<BatchMe>());
    let err = batch.send().await.unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::Forbidden { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn batch_error_without_path_fails_send() {
    let (_server, client) = answering(serde_json::json!({
        "data": { "q0": { "id": "me" }, "q1": null },
        "errors": [
            { "message": "q1 failed", "path": ["q1"] },
            { "message": "something else" }
        ]
    }))
    .await;
    let mut batch = client.query_batch();
    batch.add(client.whoami::<BatchMe>());
    batch.add(client.issue::<BatchIssue>("ENG-1".to_string()));
    let err = batch.send().await.unwrap_err();
    assert_eq!(err.graphql_errors().len(), 2, "{err:?}");

    // So does an invalid document (validation errors have no path) and a rate limit.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "errors": [{ "message": "Cannot query field",
                         "extensions": { "code": "GRAPHQL_VALIDATION_FAILED" } }]
        })))
        .mount(&server)
        .await;
    let client = Client::from_token("t")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap();
    let mut batch = client.query_batch();
    batch.add(client.whoami::<BatchMe>());
    let err = batch.send().await.unwrap_err();
    assert_eq!(err.status(), Some(400), "{err:?}");

    // A rate limit is the whole request's, even with a part's path.
    let (_server, client) = answering(serde_json::json!({
        "data": null,
        "errors": [{ "message": "Rate limit exceeded", "path": ["q0"],
                     "extensions": { "code": "RATELIMITED" } }]
    }))
    .await;
    let mut batch = client.query_batch();
    batch.add(client.whoami::<BatchMe>());
    let err = batch.send().await.unwrap_err();
    assert!(err.is_rate_limited(), "{err:?}");
}

#[tokio::test]
async fn mutation_batch_keeps_order() {
    let (server, client) = answering(serde_json::json!({ "data": {
        "q0": { "success": true, "lastSyncId": 1.0, "entityId": "c-a" },
        "q1": { "success": true, "entity": batch_issue("ENG-1") },
        "q2": { "success": false, "lastSyncId": 2.0, "entityId": "c-c" },
    } }))
    .await;
    let mut batch = client.mutation_batch();
    let a = batch.add(client.comment_delete("c-a".to_string()));
    let b = batch.add(client.issue_unarchive::<BatchIssue>("ENG-1".to_string()));
    let c = batch.add(client.comment_delete("c-c".to_string()));
    let mut out = batch.send().await.unwrap();
    assert_eq!(out.take(a).unwrap().entity_id.as_deref(), Some("c-a"));
    assert_eq!(out.take(b).unwrap().id, "ENG-1");
    // The `success` check is the part's, like a mutation sent alone.
    match out.take(c).unwrap_err() {
        lineark_sdk::LinearError::MutationFailed { operation, .. } => {
            assert_eq!(operation, "commentDelete")
        }
        other => panic!("expected MutationFailed, got {other:?}"),
    }

    let body = sent_body(&server).await;
    let query = body["query"].as_str().unwrap();
    assert!(
        query.starts_with("mutation Batch($q0_id: String!, $q1_id: String!, $q2_id: String!) { "),
        "{query}"
    );
    let at = |s: &str| query.find(s).unwrap_or_else(|| panic!("{s} in {query}"));
    assert!(
        at("q0: commentDelete(id: $q0_id)")
            < at("q1: issueUnarchive(id: $q1_id) { success entity { id title } }")
    );
    assert!(at("q1: issueUnarchive") < at("q2: commentDelete(id: $q2_id)"));
}

#[tokio::test]
async fn mutation_batch_not_retried_after_503() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503).set_body_string("unavailable"))
        .mount(&server)
        .await;
    let client = Client::from_token("t")
        .unwrap()
        .with_api_base(&server.uri())
        .unwrap()
        .with_max_retries(3);
    let mut batch = client.mutation_batch();
    batch.add(client.comment_delete("c-1".to_string()));
    let err = batch.send().await.unwrap_err();
    assert_eq!(err.status(), Some(503), "{err:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // A query batch is retried like a query (one retry: a 1 s wait).
    let client = client.with_max_retries(1);
    let mut batch = client.query_batch();
    batch.add(client.whoami::<BatchMe>());
    batch.send().await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn take_twice_is_an_error() {
    let (_server, client) =
        answering(serde_json::json!({ "data": { "q0": { "id": "me" } } })).await;
    let mut batch = client.query_batch();
    let me = batch.add(client.whoami::<BatchMe>());
    let mut out = batch.send().await.unwrap();
    out.take(me).unwrap();
    let err = out.take(me).unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::Internal(ref m) if m.contains("already taken")),
        "{err:?}"
    );
}

#[tokio::test]
async fn handle_from_other_batch_is_an_error() {
    let (_server, client) =
        answering(serde_json::json!({ "data": { "q0": { "id": "me" } } })).await;
    let mut first = client.query_batch();
    let theirs = first.add(client.whoami::<BatchMe>());
    let mut second = client.query_batch();
    let ours = second.add(client.whoami::<BatchMe>());
    let mut out = second.send().await.unwrap();
    let err = out.take(theirs).unwrap_err();
    assert!(
        matches!(err, lineark_sdk::LinearError::Internal(ref m) if m.contains("another batch")),
        "{err:?}"
    );
    // The part is still there for its own handle.
    assert_eq!(out.take(ours).unwrap().id, "me");
}

#[tokio::test]
async fn empty_batch_sends_nothing() {
    let (server, client) = answering(serde_json::json!({ "data": {} })).await;
    let batch = client.query_batch();
    assert!(batch.is_empty());
    batch.send().await.unwrap();
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn direct_query_still_awaits() {
    let (server, client) =
        answering(serde_json::json!({ "data": { "issue": batch_issue("ENG-1") } })).await;
    let a = client
        .issue::<BatchIssue>("ENG-1".to_string())
        .await
        .unwrap();
    let b = client
        .issue::<BatchIssue>("ENG-1".to_string())
        .send()
        .await
        .unwrap();
    assert_eq!((a.id.as_str(), b.id.as_str()), ("ENG-1", "ENG-1"));
    // Where a `Future` is required: `.into_future()` (or `.send()`).
    use std::future::IntoFuture;
    let (c, d) = tokio::join!(
        client
            .issue::<BatchIssue>("ENG-1".to_string())
            .into_future(),
        client.issue::<BatchIssue>("ENG-1".to_string()).send(),
    );
    assert_eq!(c.unwrap().id, d.unwrap().id);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
    let bodies: Vec<Value> = requests
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
    assert_eq!(
        bodies[0]["query"],
        "query Issue_BatchIssue($id: String!) { issue(id: $id) { id title } }"
    );

    // A builder awaits too, and its future is `Send`.
    let (_server, client) = setup("teams").await;
    let teams = client.teams::<BatchTeam>().first(1).await.unwrap();
    assert!(teams.nodes.is_empty());
    fn assert_send<F: Send>(_: F) {}
    assert_send(client.teams::<BatchTeam>().into_future());
    assert_send(client.comment_delete("c".to_string()).into_future());
}

// ── Small builders and boxed futures (#267) ─────────────────────────────────────

#[test]
fn builders_are_small() {
    use lineark_sdk::generated::mutations::IssueCreateMutation;
    use lineark_sdk::generated::queries::{
        HistoryOfIssueQueryBuilder, IssuesQueryBuilder, ProjectsQueryBuilder,
    };
    // An unboxed `IssueFilter` alone is several KB; boxed, a builder is a few words
    // per argument. The structs have no bound on `T`, so `()` stands in for it.
    let sizes = [
        (
            "IssuesQueryBuilder",
            std::mem::size_of::<IssuesQueryBuilder<'static, ()>>(),
        ),
        (
            "ProjectsQueryBuilder",
            std::mem::size_of::<ProjectsQueryBuilder<'static, ()>>(),
        ),
        (
            "IssueCreateMutation",
            std::mem::size_of::<IssueCreateMutation<'static, ()>>(),
        ),
        (
            "HistoryOfIssueQueryBuilder",
            std::mem::size_of::<HistoryOfIssueQueryBuilder<'static, ()>>(),
        ),
    ];
    for (name, size) in sizes {
        assert!(size <= 256, "{name} is {size} bytes");
    }
}

#[test]
fn all_returns_a_boxed_future() {
    let client = Client::from_token("test-token").unwrap();
    let _: lineark_sdk::BoxFuture<'_, _> = client.issues::<PagedIssue>().all(10);
    let future = client
        .issues::<PagedIssue>()
        .filter(lineark_sdk::generated::inputs::IssueFilter::default())
        .all(10);
    assert_eq!(
        std::mem::size_of_val(&future),
        std::mem::size_of::<lineark_sdk::BoxFuture<'_, ()>>()
    );
    assert_eq!(
        std::mem::size_of_val(&future),
        2 * std::mem::size_of::<usize>()
    );
}

/// A chain of 8 `async fn`s, the innermost calling `.all()` with a filter: with an
/// unboxed builder and an unboxed `all()` future, each level carried (and in a
/// debug build, copied through its stack frame) the whole paging state.
mod deep_await {
    use super::PagedIssue;
    use lineark_sdk::generated::inputs::IssueFilter;
    use lineark_sdk::Client;

    async fn level0(client: &Client) -> usize {
        client
            .issues::<PagedIssue>()
            .filter(IssueFilter::default())
            .all(10)
            .await
            .unwrap()
            .nodes
            .len()
    }
    async fn level1(client: &Client) -> usize {
        level0(client).await
    }
    async fn level2(client: &Client) -> usize {
        level1(client).await
    }
    async fn level3(client: &Client) -> usize {
        level2(client).await
    }
    async fn level4(client: &Client) -> usize {
        level3(client).await
    }
    async fn level5(client: &Client) -> usize {
        level4(client).await
    }
    async fn level6(client: &Client) -> usize {
        level5(client).await
    }
    pub async fn level7(client: &Client) -> usize {
        level6(client).await
    }
}

#[test]
fn deep_await_fits_a_small_stack() {
    // The mock server runs on its own runtime; the chain runs on a thread with a
    // 512 KB stack. With this change it needs about 155 KB (the runtime, reqwest and
    // serde in a debug build); with unboxed builders and `all()` it needed over 768 KB.
    let server_runtime = tokio::runtime::Runtime::new().unwrap();
    let (_server, client) = server_runtime.block_on(paged_server(&[&["a", "b"]], None));
    let nodes = std::thread::Builder::new()
        .name("deep_await_fits_a_small_stack".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(deep_await::level7(&client))
        })
        .unwrap()
        .join()
        .expect("the chain completes on a 512 KB stack");
    assert_eq!(nodes, 2);
}
