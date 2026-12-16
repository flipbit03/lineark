//! Online integration tests for the lineark SDK against a real Linear workspace.
//!
//! These tests require a valid Linear API token at `~/.linear_api_token_test`.
//! When the token file is missing, tests are automatically skipped with a message.
//!
//! The token should be connected to a test workspace — never use production tokens here.

use lineark_sdk::generated::types::*;
use lineark_sdk::Client;
use lineark_test_utils::*;

fn test_client() -> Client {
    Client::from_token(test_token()).expect("failed to create test client")
}

fn main() {
    let mut args = libtest_with::Arguments::from_args();
    // Online tests share free-plan workspaces: serial unless the caller asks otherwise.
    args.test_threads.get_or_insert(1);
    let (_env, tests) = online::_runtime_tests();
    libtest_with::run(&args, tests).exit();
}

#[test_with::module]
mod online {
    // ── Viewer ──────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn viewer_returns_authenticated_user() {
        block_on(async {
            let client = test_client();
            let user = client.whoami::<User>().await.unwrap();
            assert!(user.id.is_some(), "viewer should have an id");
            assert!(user.email.is_some(), "viewer should have an email");
            assert!(user.active.is_some(), "viewer should have active status");
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn viewer_fields_deserialize_correctly() {
        block_on(async {
            let client = test_client();
            let user = client.whoami::<User>().await.unwrap();
            assert!(user.id.is_some());
            assert!(user.name.is_some());
            assert!(user.email.is_some());
            let active = user.active.expect("viewer should have active field");
            assert!(active, "test user should be active");
        })
    }

    // ── Teams ───────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_returns_at_least_one_team() {
        block_on(async {
            let client = test_client();
            let _team = create_test_team(&client).await;
            let conn = client.teams::<Team>().first(10).send().await.unwrap();
            assert!(
                !conn.nodes.is_empty(),
                "workspace should have at least one team"
            );
            let team = &conn.nodes[0];
            assert!(team.id.is_some());
            assert!(team.name.is_some());
            assert!(team.key.is_some());
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn team_by_id() {
        block_on(async {
            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();
            let team = client.team::<Team>(team_id.clone()).await.unwrap();
            assert_eq!(team.id, Some(team_id));
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn team_fields_deserialize_correctly() {
        block_on(async {
            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();
            let team = client.team::<Team>(team_id).await.unwrap();
            assert!(team.id.is_some());
            assert!(team.key.is_some());
            assert!(team.name.is_some());
            let key = team.key.as_ref().unwrap();
            assert!(!key.is_empty());
        })
    }

    // ── Users ───────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn users_returns_at_least_one_user() {
        block_on(async {
            let client = test_client();
            let conn = client.users::<User>().last(10).send().await.unwrap();
            assert!(
                !conn.nodes.is_empty(),
                "workspace should have at least one user"
            );
            let user = &conn.nodes[0];
            assert!(user.id.is_some());
            assert!(user.name.is_some());
        })
    }

    // ── Projects ────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client.projects::<Project>().first(10).send().await.unwrap();
            // Connection should deserialize; verify page_info is present.
            let _ = conn.page_info;
        })
    }

    // ── Issues ──────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client.issues::<Issue>().first(5).send().await.unwrap();
            for issue in &conn.nodes {
                assert!(issue.id.is_some());
            }
        })
    }

    // ── Issue Labels ────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_labels_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client
                .issue_labels::<IssueLabel>()
                .first(10)
                .send()
                .await
                .unwrap();
            for label in &conn.nodes {
                assert!(label.id.is_some());
                assert!(label.name.is_some());
            }
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_label_create_update_and_delete() {
        block_on(async {
            use lineark_sdk::generated::inputs::{IssueLabelCreateInput, IssueLabelUpdateInput};

            let client = test_client();

            // Create a workspace-level label with a unique name.
            let unique = format!(
                "[test] sdk-label {}",
                &uuid::Uuid::new_v4().to_string()[..8]
            );
            let input = IssueLabelCreateInput {
                name: unique.clone(),
                color: Some("#eb5757".to_string()).into(),
                ..Default::default()
            };
            let label = retry_create(|| {
                let input = input.clone();
                async { client.issue_label_create::<IssueLabel>(input).send().await }
            })
            .await;
            let label_id = label.id.clone().unwrap();
            let _label_guard = LabelGuard {
                token: test_token(),
                id: label_id.clone(),
            };
            assert!(!label_id.is_empty());
            assert_eq!(label.name, Some(unique));
            assert_eq!(label.color, Some("#eb5757".to_string()));

            // Update the label's color.
            let update_input = IssueLabelUpdateInput {
                color: Some("#4ea7fc".to_string()).into(),
                ..Default::default()
            };
            let updated = client
                .issue_label_update::<IssueLabel>(update_input, label_id.clone())
                .send()
                .await
                .unwrap();
            assert!(updated.id.is_some());
            assert_eq!(updated.color, Some("#4ea7fc".to_string()));

            // Delete the label.
            client.issue_label_delete(label_id).await.unwrap();
        })
    }

    // ── Cycles ──────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn cycles_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client.cycles::<Cycle>().first(10).send().await.unwrap();
            for cycle in &conn.nodes {
                assert!(cycle.id.is_some());
            }
        })
    }

    // ── Workflow States ─────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn workflow_states_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client
                .workflow_states::<WorkflowState>()
                .first(50)
                .send()
                .await
                .unwrap();
            assert!(
                !conn.nodes.is_empty(),
                "workspace should have workflow states"
            );
            let state = &conn.nodes[0];
            assert!(state.id.is_some());
            assert!(state.name.is_some());
        })
    }

    // ── Search ──────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn search_issues_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client
                .search_issues::<IssueSearchResult>("test")
                .first(5)
                .send()
                .await
                .unwrap();
            for issue in &conn.nodes {
                assert!(issue.id.is_some());
            }
        })
    }

    // ── Builder parameter stress tests ─────────────────────────────────────
    // These verify that each builder setter actually affects the API response.

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn first_limits_result_count() {
        block_on(async {
            let client = test_client();
            // Workflow states typically have 5+ (Triage, Backlog, Todo, In Progress, Done, Canceled).
            let all = client
                .workflow_states::<WorkflowState>()
                .first(50)
                .send()
                .await
                .unwrap();
            assert!(
                all.nodes.len() >= 2,
                "need at least 2 workflow states to test first(), got {}",
                all.nodes.len()
            );
            let limited = client
                .workflow_states::<WorkflowState>()
                .first(1)
                .send()
                .await
                .unwrap();
            assert_eq!(
                limited.nodes.len(),
                1,
                "first(1) should return exactly 1 item"
            );
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn last_returns_different_item_than_first() {
        block_on(async {
            let client = test_client();
            let all = client
                .workflow_states::<WorkflowState>()
                .first(50)
                .send()
                .await
                .unwrap();
            if all.nodes.len() < 2 {
                // Can't distinguish first vs last with <2 items, skip.
                return;
            }
            let from_first = client
                .workflow_states::<WorkflowState>()
                .first(1)
                .send()
                .await
                .unwrap();
            let from_last = client
                .workflow_states::<WorkflowState>()
                .last(1)
                .send()
                .await
                .unwrap();
            assert_eq!(from_first.nodes.len(), 1);
            assert_eq!(from_last.nodes.len(), 1);
            // first(1) and last(1) should be different items (first vs last of the list).
            assert_ne!(
                from_first.nodes[0].id, from_last.nodes[0].id,
                "first(1) and last(1) should return different workflow states"
            );
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn after_cursor_paginates_to_next_page() {
        block_on(async {
            let client = test_client();
            let all = client
                .workflow_states::<WorkflowState>()
                .first(50)
                .send()
                .await
                .unwrap();
            if all.nodes.len() < 2 {
                return;
            }
            // Fetch first page of 1.
            let page1 = client
                .workflow_states::<WorkflowState>()
                .first(1)
                .send()
                .await
                .unwrap();
            assert_eq!(page1.nodes.len(), 1);
            let cursor = page1
                .page_info
                .end_cursor
                .as_ref()
                .expect("first page should have endCursor");

            // Fetch second page using after(cursor).
            let page2 = client
                .workflow_states::<WorkflowState>()
                .first(1)
                .after(cursor)
                .send()
                .await
                .unwrap();
            assert_eq!(page2.nodes.len(), 1);
            assert_ne!(
                page1.nodes[0].id, page2.nodes[0].id,
                "after(cursor) should return a different item than page 1"
            );
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn include_archived_does_not_error() {
        block_on(async {
            let client = test_client();
            // Just verify the parameter is accepted by the API without error.
            let _ = client
                .teams::<Team>()
                .first(1)
                .include_archived(true)
                .send()
                .await
                .unwrap();
            let _ = client
                .teams::<Team>()
                .first(1)
                .include_archived(false)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn search_issues_term_filters_results() {
        block_on(async {
            use lineark_sdk::generated::inputs::IssueCreateInput;

            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create an issue with a unique title.
            let unique = format!("[builder-test-{}]", uuid::Uuid::new_v4());
            let input = IssueCreateInput {
                title: Some(unique.clone()).into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Linear's search index is eventually consistent — retry with generous backoff.
            let search_unique = unique.clone();
            let result = retry_search(
                || {
                    client
                        .search_issues::<IssueSearchResult>(&search_unique)
                        .first(5)
                        .send()
                },
                |conn| {
                    conn.nodes.iter().any(|n| {
                        n.title
                            .as_deref()
                            .is_some_and(|t| t.contains(&search_unique))
                    })
                },
            )
            .await;
            assert!(
                result.is_some(),
                "search_issues(term) should find the created issue"
            );

            // Search for nonsense — should NOT find it.
            let not_found = client
                .search_issues::<IssueSearchResult>("xyzzy_nonexistent_99999")
                .first(5)
                .send()
                .await
                .expect("nonsense search should not be rate-limited");
            let false_match = not_found
                .nodes
                .iter()
                .any(|n| n.title.as_deref().is_some_and(|t| t.contains(&unique)));
            assert!(
                !false_match,
                "search with different term should not find our issue"
            );

            // Clean up.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn search_issues_team_id_filters_by_team() {
        block_on(async {
            use lineark_sdk::generated::inputs::IssueCreateInput;

            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create an issue with a unique title in the first team.
            let unique = format!("[team-filter-{}]", uuid::Uuid::new_v4());
            let input = IssueCreateInput {
                title: Some(unique.clone()).into(),
                team_id: team_id.clone(),
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Linear's search index is eventually consistent — retry with generous backoff.
            let search_unique = unique.clone();
            let search_team_id = team_id.clone();
            let result = retry_search(
                || {
                    client
                        .search_issues::<IssueSearchResult>(&search_unique)
                        .first(5)
                        .team_id(&search_team_id)
                        .send()
                },
                |conn| {
                    conn.nodes.iter().any(|n| {
                        n.title
                            .as_deref()
                            .is_some_and(|t| t.contains(&search_unique))
                    })
                },
            )
            .await;
            assert!(
                result.is_some(),
                "search with correct team_id should find the issue"
            );

            // Search with a fake team_id — should NOT find it.
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let with_wrong_team = client
                .search_issues::<IssueSearchResult>(&unique)
                .first(5)
                .team_id("00000000-0000-0000-0000-000000000000")
                .send()
                .await
                .expect("wrong-team search should not be rate-limited");
            let false_match = with_wrong_team
                .nodes
                .iter()
                .any(|n| n.title.as_deref().is_some_and(|t| t.contains(&unique)));
            assert!(
                !false_match,
                "search with wrong team_id should not find the issue"
            );

            // Clean up.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn users_include_disabled_accepted() {
        block_on(async {
            let client = test_client();
            // Verify include_disabled parameter is accepted without error.
            let _ = client
                .users::<User>()
                .include_disabled(true)
                .first(5)
                .send()
                .await
                .unwrap();
            let _ = client
                .users::<User>()
                .include_disabled(false)
                .first(5)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn no_params_returns_defaults() {
        block_on(async {
            let client = test_client();
            // Calling send() with no setters should work (all params null = API defaults).
            let conn = client.teams::<Team>().send().await.unwrap();
            assert!(
                !conn.nodes.is_empty(),
                "teams() with no params should return results"
            );
            let conn = client.issues::<Issue>().send().await.unwrap();
            // issues() with no filter returns all non-archived issues.
            // Just verify it doesn't error.
            for issue in &conn.nodes {
                assert!(issue.id.is_some());
            }
        })
    }

    // ── Mutations ────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_create_and_delete() {
        block_on(async {
            use lineark_sdk::generated::inputs::IssueCreateInput;

            let client = test_client();

            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create an issue.
            let title = format!(
                "[test] SDK issue_create_and_delete {}",
                &uuid::Uuid::new_v4().to_string()[..8]
            );
            let input = IssueCreateInput {
                title: Some(title).into(),
                team_id,
                description: Some("Automated test — will be deleted immediately.".to_string())
                    .into(),
                priority: Some(4).into(), // Low
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };
            assert!(!issue_id.is_empty());

            // Permanently delete the issue to keep the workspace clean.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_update() {
        block_on(async {
            use lineark_sdk::generated::inputs::{IssueCreateInput, IssueUpdateInput};

            let client = test_client();

            // Create an issue to update.
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            let suffix = &uuid::Uuid::new_v4().to_string()[..8];
            let input = IssueCreateInput {
                title: Some(format!("[test] SDK issue_update {suffix}")).into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Update the issue.
            let update_input = IssueUpdateInput {
                title: Some(format!("[test] SDK issue_update — updated {suffix}")).into(),
                priority: Some(3).into(), // Medium
                ..Default::default()
            };
            let updated_entity = client
                .issue_update::<Issue>(update_input, issue_id.clone())
                .await
                .unwrap();
            // Verify the returned entity has an id.
            assert!(updated_entity.id.is_some());

            // Clean up: permanently delete.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_archive_and_unarchive() {
        block_on(async {
            use lineark_sdk::generated::inputs::IssueCreateInput;

            let client = test_client();

            // Create an issue to archive.
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            let input = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK issue_archive_and_unarchive {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Archive the issue — success is verified by not returning an error.
            client
                .issue_archive::<Issue>(issue_id.clone())
                .send()
                .await
                .unwrap();

            // Unarchive the issue.
            client
                .issue_unarchive::<Issue>(issue_id.clone())
                .await
                .unwrap();

            // Clean up: permanently delete.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comment_create() {
        block_on(async {
            use lineark_sdk::generated::inputs::{CommentCreateInput, IssueCreateInput};

            let client = test_client();

            // Create an issue to comment on.
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            let issue_input = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK comment_create {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let issue_entity = retry_create(|| {
                let issue_input = issue_input.clone();
                async { client.issue_create::<Issue>(issue_input).await }
            })
            .await;
            let issue_id = issue_entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // A small file embedded in the comment, to read back as a signed URL.
            let file_content = b"signed url test".to_vec();
            let asset_url = client
                .upload_file("signed.txt", "text/plain", file_content.clone(), false)
                .await
                .unwrap()
                .asset_url;

            // Create a comment with a client-chosen id, fresh on every attempt
            // (pillar 2), and keep the id that succeeded.
            let comment_input = CommentCreateInput {
                body: Some(format!(
                    "Automated test comment from lineark SDK. ![f]({asset_url})"
                ))
                .into(),
                issue_id: Some(issue_id.clone()).into(),
                ..Default::default()
            };
            let comment_entity = retry_create(|| {
                let mut comment_input = comment_input.clone();
                comment_input.id = Some(uuid::Uuid::new_v4().to_string()).into();
                async { client.comment_create::<Comment>(comment_input).await }
            })
            .await;
            let comment_id = comment_entity.id.clone().expect("comment id");

            // Creating it again with the same id is a conflict (what makes a create
            // with a client-chosen id idempotent). No retries: one request.
            let again = CommentCreateInput {
                id: Some(comment_id.clone()).into(),
                ..comment_input.clone()
            };
            let err = client
                .comment_create::<Comment>(again)
                .await
                .expect_err("a second create with the same id must fail");
            assert!(err.is_conflict(), "expected a conflict, got: {err:?}");

            // Read it back with signed file URLs: the URL in the body works with no
            // token, while the unsigned one doesn't.
            let signed = client
                .clone()
                .with_signed_file_urls(std::time::Duration::from_secs(120));
            let read = signed
                .comment::<Comment>()
                .id(comment_id.clone())
                .send()
                .await
                .unwrap();
            let body = read.body.unwrap_or_default();
            let start = body.find("](").expect("an embedded file link") + 2;
            let end = start + body[start..].find(')').expect("link end");
            let signed_url = &body[start..end];
            assert_ne!(signed_url, asset_url, "the URL should come back signed");
            let anonymous = lineark_sdk::http_client_builder()
                .redirect(lineark_sdk::reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let fetched = lineark_sdk::http_client_builder()
                .build()
                .unwrap()
                .get(signed_url)
                .send()
                .await
                .unwrap();
            assert_eq!(fetched.status(), 200, "signed URL without a token");
            assert_eq!(fetched.bytes().await.unwrap().to_vec(), file_content);
            let unsigned = anonymous.get(&asset_url).send().await.unwrap();
            let unsigned_ok = unsigned.status() == 200
                && unsigned.bytes().await.unwrap().to_vec() == file_content;
            assert!(
                !unsigned_ok,
                "the unsigned URL must not serve the file without a token"
            );

            // Clean up: permanently delete the issue.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    // ── Documents ────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn documents_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client
                .documents::<Document>()
                .first(10)
                .send()
                .await
                .unwrap();
            // Connection should deserialize; may be empty if workspace has no docs.
            let _ = conn.page_info;
            for doc in &conn.nodes {
                assert!(doc.id.is_some());
            }
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn document_create_update_and_delete() {
        block_on(async {
            use lineark_sdk::generated::inputs::{
                DocumentCreateInput, DocumentUpdateInput, IssueCreateInput,
            };

            let client = test_client();

            // Linear requires exactly one container (project, issue or release);
            // use an issue in a fresh test team.
            let team = create_test_team(&client).await;
            let suffix = &uuid::Uuid::new_v4().to_string()[..8];
            let issue_input = IssueCreateInput {
                title: Some(format!("[test] SDK document parent {suffix}")).into(),
                team_id: team.id.clone(),
                ..Default::default()
            };
            let issue_entity = retry_create(|| {
                let issue_input = issue_input.clone();
                async { client.issue_create::<Issue>(issue_input).await }
            })
            .await;
            let issue_id = issue_entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Create a document.
            let title = format!("[test] SDK document_create_update_and_delete {suffix}");
            let input = DocumentCreateInput {
                title: title.clone(),
                content: Some("Automated test document content.".to_string()).into(),
                issue_id: Some(issue_id).into(),
                ..Default::default()
            };
            let doc_entity = retry_create(|| {
                let input = input.clone();
                async { client.document_create::<Document>(input).await }
            })
            .await;
            let doc_id = doc_entity.id.clone().unwrap();
            let _doc_guard = DocumentGuard {
                token: test_token(),
                id: doc_id.clone(),
            };
            assert!(!doc_id.is_empty());

            // Read the document by ID.
            let fetched = client.document::<Document>(doc_id.clone()).await.unwrap();
            assert_eq!(fetched.id, Some(doc_id.clone()));
            assert_eq!(fetched.title, Some(title));

            // Update the document.
            let update_input = DocumentUpdateInput {
                title: Some(format!("[test] SDK document — updated {suffix}")).into(),
                content: Some("Updated content.".to_string()).into(),
                ..Default::default()
            };
            // Just verify the update succeeded.
            client
                .document_update::<Document>(update_input, doc_id.clone())
                .await
                .unwrap();

            // Delete the document.
            client
                .document_delete::<Document>(doc_id)
                .send()
                .await
                .unwrap();
        })
    }

    // ── Issue Relations ─────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_relations_returns_connection() {
        block_on(async {
            let client = test_client();
            let conn = client
                .issue_relations::<IssueRelation>()
                .first(10)
                .send()
                .await
                .unwrap();
            // Connection should deserialize; may be empty.
            let _ = conn.page_info;
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_relation_create_between_two_issues() {
        block_on(async {
            use lineark_sdk::generated::enums::IssueRelationType;
            use lineark_sdk::generated::inputs::{IssueCreateInput, IssueRelationCreateInput};

            let client = test_client();

            // Create a team for the test issues.
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create two issues to relate.
            let suffix = &uuid::Uuid::new_v4().to_string()[..8];
            let input_a = IssueCreateInput {
                title: Some(format!("[test] relation issue A {suffix}")).into(),
                team_id: team_id.clone(),
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity_a = retry_create(|| {
                let input_a = input_a.clone();
                async { client.issue_create::<Issue>(input_a).await }
            })
            .await;
            let issue_a_id = entity_a.id.clone().unwrap();
            let _issue_a_guard = IssueGuard {
                token: test_token(),
                id: issue_a_id.clone(),
            };

            let input_b = IssueCreateInput {
                title: Some(format!("[test] relation issue B {suffix}")).into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity_b = retry_create(|| {
                let input_b = input_b.clone();
                async { client.issue_create::<Issue>(input_b).await }
            })
            .await;
            let issue_b_id = entity_b.id.clone().unwrap();
            let _issue_b_guard = IssueGuard {
                token: test_token(),
                id: issue_b_id.clone(),
            };

            // Create a "blocks" relation: A blocks B.
            let relation_input = IssueRelationCreateInput {
                id: lineark_sdk::MaybeUndefined::Undefined,
                issue_id: issue_a_id.clone(),
                related_issue_id: issue_b_id.clone(),
                r#type: IssueRelationType::Blocks,
            };
            let relation_entity = retry_create(|| {
                let relation_input = relation_input.clone();
                async {
                    client
                        .issue_relation_create::<IssueRelation>(relation_input)
                        .send()
                        .await
                }
            })
            .await;
            assert!(relation_entity.id.is_some(), "relation should have an id");

            // Verify the relation is queryable.
            let relation_id = relation_entity.id.clone().unwrap();
            let fetched = client
                .issue_relation::<IssueRelation>(relation_id)
                .await
                .unwrap();
            assert!(fetched.id.is_some());

            // Clean up: delete both issues (cascades the relation).
            client
                .issue_delete::<Issue>(issue_a_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
            client
                .issue_delete::<Issue>(issue_b_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    // ── File Upload ─────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn file_upload_returns_signed_url() {
        block_on(async {
            let client = test_client();

            // Request a signed upload URL for a small file.
            let upload_file = client
                .file_upload::<UploadFile>(100, "text/plain", "test.txt")
                .send()
                .await
                .unwrap();

            // Generic over the `uploadFile` object.
            assert!(upload_file.upload_url.is_some(), "should have uploadUrl");
            assert!(upload_file.asset_url.is_some(), "should have assetUrl");
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn upload_file_end_to_end() {
        block_on(async {
            let client = test_client();

            // Upload a small text file.
            let content = b"lineark SDK test upload content".to_vec();
            let result = client
                .upload_file("test-upload.txt", "text/plain", content, false)
                .await
                .unwrap();

            assert!(
                !result.asset_url.is_empty(),
                "asset_url should be non-empty"
            );
            assert!(
                result.asset_url.starts_with("https://"),
                "asset_url should be an HTTPS URL, got: {}",
                result.asset_url
            );
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn upload_then_download_round_trip() {
        block_on(async {
            let client = test_client();

            // Upload a file with known content.
            let content = b"SDK round-trip test content 12345".to_vec();
            let upload_result = client
                .upload_file("round-trip.txt", "text/plain", content.clone(), false)
                .await
                .unwrap();
            assert!(!upload_result.asset_url.is_empty());

            // Download it back via download_url.
            let download_result = client.download_url(&upload_result.asset_url).await.unwrap();
            assert_eq!(
                download_result.bytes, content,
                "downloaded bytes should match uploaded content"
            );
            assert!(
                download_result
                    .content_type
                    .as_deref()
                    .is_some_and(|ct| ct.contains("text/plain")),
                "content type should be text/plain, got: {:?}",
                download_result.content_type
            );

            // And through the builder: Linear-only, streamed into a writer.
            let mut streamed = Vec::new();
            let info = client
                .download(&upload_result.asset_url)
                .linear_only()
                .to_writer(&mut streamed)
                .await
                .unwrap();
            assert_eq!(streamed, content);
            assert_eq!(info.bytes_written, content.len() as u64);
        })
    }

    // ── Batch mutations ──────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_batch_update_changes_priority() {
        block_on(async {
            use lineark_sdk::generated::inputs::{IssueCreateInput, IssueUpdateInput};

            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create two issues.
            let input_a = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK batch_update A {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id: team_id.clone(),
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity_a = retry_create(|| {
                let input_a = input_a.clone();
                async { client.issue_create::<Issue>(input_a).await }
            })
            .await;
            let id_a = entity_a.id.clone().unwrap();
            let _guard_a = IssueGuard {
                token: test_token(),
                id: id_a.clone(),
            };

            let input_b = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK batch_update B {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity_b = retry_create(|| {
                let input_b = input_b.clone();
                async { client.issue_create::<Issue>(input_b).await }
            })
            .await;
            let id_b = entity_b.id.clone().unwrap();
            let _guard_b = IssueGuard {
                token: test_token(),
                id: id_b.clone(),
            };

            // Batch update both issues' priority.
            let update_input = IssueUpdateInput {
                priority: Some(2).into(),
                ..Default::default()
            };
            let result = client
                .issue_batch_update::<Issue>(update_input, vec![id_a, id_b])
                .await
                .unwrap();

            assert_eq!(result.len(), 2, "batch update should return 2 issues");
            for issue in &result {
                assert!(issue.id.is_some());
            }
        })
    }

    // ── Error handling ──────────────────────────────────────────────────────

    // ── Team CRUD ────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn team_create_update_and_delete() {
        block_on(async {
            use lineark_sdk::generated::inputs::{TeamCreateInput, TeamUpdateInput};

            let client = test_client();

            // Create a team with a unique name.
            let unique = format!("[test] sdk-team {}", &uuid::Uuid::new_v4().to_string()[..8]);
            let input = TeamCreateInput {
                name: unique.clone(),
                ..Default::default()
            };
            let team = retry_create(|| {
                let input = input.clone();
                async { client.team_create::<Team>(input).send().await }
            })
            .await;
            let team_id = team.id.clone().unwrap();
            let _team_guard = TeamGuard {
                token: test_token(),
                id: team_id.clone(),
            };
            assert!(!team_id.is_empty());
            assert_eq!(team.name, Some(unique));

            // Update the team's description.
            let update_input = TeamUpdateInput {
                description: Some("Updated by SDK test.".to_string()).into(),
                ..Default::default()
            };
            let updated = client
                .team_update::<Team>(update_input, team_id.clone())
                .send()
                .await
                .unwrap();
            assert!(updated.id.is_some());

            // Verify the update by reading the team.
            let fetched = client.team::<Team>(team_id.clone()).await.unwrap();
            assert_eq!(
                fetched.description,
                Some("Updated by SDK test.".to_string())
            );

            // Delete the team.
            client.team_delete(team_id).await.unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn team_membership_create_and_delete() {
        block_on(async {
            use lineark_sdk::generated::inputs::{TeamCreateInput, TeamMembershipCreateInput};

            let client = test_client();

            // Create a team (the authenticated user becomes creator + auto-member).
            let unique = format!(
                "[test] sdk-member {}",
                &uuid::Uuid::new_v4().to_string()[..8]
            );
            let input = TeamCreateInput {
                name: unique,
                ..Default::default()
            };
            let team = retry_create(|| {
                let input = input.clone();
                async { client.team_create::<Team>(input).send().await }
            })
            .await;
            let team_id = team.id.clone().unwrap();
            let _team_guard = TeamGuard {
                token: test_token(),
                id: team_id.clone(),
            };

            // Discover a different user to add as a member.
            let viewer = client.whoami::<User>().await.unwrap();
            let my_id = viewer.id.clone().unwrap();
            let all_users = client.users::<User>().last(250).send().await.unwrap();
            let other_user = all_users
                .nodes
                .iter()
                .find(|u| u.id.as_deref() != Some(&my_id))
                .expect("workspace must have at least two users to run this test");
            let other_user_id = other_user.id.clone().unwrap();

            // Add the other user as a member — must succeed cleanly.
            let membership_input = TeamMembershipCreateInput {
                team_id: team_id.clone(),
                user_id: other_user_id,
                ..Default::default()
            };
            let membership = retry_create(|| {
                let membership_input = membership_input.clone();
                async {
                    client
                        .team_membership_create::<TeamMembership>(membership_input)
                        .await
                }
            })
            .await;
            let membership_id = membership.id.clone().unwrap();
            assert!(!membership_id.is_empty());

            // Delete the membership.
            client
                .team_membership_delete(membership_id)
                .send()
                .await
                .unwrap();

            // Clean up: delete the team.
            client.team_delete(team_id).await.unwrap();
        })
    }

    // ── Arguments on nested fields (#213) ─────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn nested_field_arguments_limit_results() {
        block_on(async {
            use lineark_sdk::generated::inputs::{CommentCreateInput, IssueCreateInput};
            use lineark_sdk::{Connection, GraphQLFields};

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Comment)]
            #[allow(dead_code)]
            struct CommentRow {
                id: Option<String>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Issue)]
            #[allow(dead_code)]
            struct IssueWithComments {
                id: Option<String>,
                #[graphql(nested, args(first = 1))]
                comments: Connection<CommentRow>,
            }

            let client = test_client();
            let team = create_test_team(&client).await;
            let suffix = &uuid::Uuid::new_v4().to_string()[..8];

            let issue_input = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK nested_field_arguments_limit_results {suffix}"
                ))
                .into(),
                team_id: team.id.clone(),
                priority: Some(4).into(),
                ..Default::default()
            };
            let issue = retry_create(|| {
                let issue_input = issue_input.clone();
                async { client.issue_create::<Issue>(issue_input).await }
            })
            .await;
            let issue_id = issue.id.clone().unwrap();
            // Permanently deleting the issue deletes its comments too.
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            for n in 1..=2 {
                let comment_input = CommentCreateInput {
                    body: Some(format!("[test] nested args comment {n} {suffix}")).into(),
                    issue_id: Some(issue_id.clone()).into(),
                    ..Default::default()
                };
                retry_create(|| {
                    let comment_input = comment_input.clone();
                    async { client.comment_create::<Comment>(comment_input).await }
                })
                .await;
            }

            // `comments(first: 1)`: one comment, and a next page with the other.
            let read = retry_search(
                || client.issue::<IssueWithComments>(issue_id.clone()),
                |i| i.comments.page_info.has_next_page,
            )
            .await
            .expect("the issue should show a second page of comments");
            assert_eq!(read.id.as_deref(), Some(issue_id.as_str()));
            assert_eq!(read.comments.nodes.len(), 1, "{read:?}");
            assert!(read.comments.page_info.has_next_page, "{read:?}");
        })
    }

    // ── Aliases (#217) ────────────────────────────────────────────────────

    /// Linear accepts one field selected twice under two aliases with different
    /// arguments, and each list honours its own `first`. Needs no setup: a viewer
    /// with no assigned issues passes too.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn aliased_fields_select_the_same_field_twice() {
        block_on(async {
            use lineark_sdk::{Connection, GraphQLFields};

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Issue)]
            #[allow(dead_code)]
            struct IssueRow {
                id: Option<String>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = User)]
            #[serde(rename_all = "camelCase")]
            struct ViewerTwice {
                id: Option<String>,
                #[graphql(field = "assignedIssues", nested, args(first = 1))]
                newest_one: Connection<IssueRow>,
                #[graphql(field = "assignedIssues", nested, args(first = 2))]
                newest_two: Connection<IssueRow>,
            }

            let client = test_client();
            let viewer = client.whoami::<ViewerTwice>().await.unwrap();
            assert!(viewer.id.is_some(), "{viewer:?}");
            assert!(viewer.newest_one.nodes.len() <= 1, "{viewer:?}");
            assert!(viewer.newest_two.nodes.len() <= 2, "{viewer:?}");
        })
    }

    // ── Interfaces and unions (#214) ──────────────────────────────────────

    /// Linear accepts `__typename` and an inline fragment on the `Notification`
    /// interface, and a derived enum's one fragment per variant (#215). Needs no
    /// setup: an empty inbox passes too.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn notifications_with_inline_fragments() {
        block_on(async {
            use lineark_sdk::GraphQLFields;

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Comment)]
            #[allow(dead_code)]
            struct CommentRow {
                body: Option<String>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Issue)]
            #[allow(dead_code)]
            struct IssueRow {
                identifier: Option<String>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Notification)]
            #[allow(dead_code)]
            struct MentionRow {
                #[graphql(typename)]
                #[serde(rename = "__typename")]
                kind: String,
                id: String,
                #[graphql(on = IssueNotification, nested)]
                comment: Option<CommentRow>,
                #[graphql(on = IssueNotification, nested)]
                issue: Option<IssueRow>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = IssueNotification)]
            #[allow(dead_code)]
            struct IssueNotifRow {
                id: String,
                #[graphql(nested)]
                issue: Option<IssueRow>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = ProjectNotification)]
            #[serde(rename_all = "camelCase")]
            #[allow(dead_code)]
            struct ProjectNotifRow {
                id: String,
                project_id: Option<String>,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Notification)]
            #[serde(tag = "__typename")]
            #[allow(dead_code)]
            enum Inbox {
                IssueNotification(IssueNotifRow),
                #[serde(rename = "ProjectNotification")]
                Project(ProjectNotifRow),
                #[serde(other)]
                Other,
            }

            let client = test_client();
            let page = client
                .notifications::<MentionRow>()
                .first(10)
                .send()
                .await
                .unwrap();
            for n in &page.nodes {
                assert!(!n.kind.is_empty(), "{n:?}");
                assert!(!n.id.is_empty(), "{n:?}");
                if n.kind != "IssueNotification" {
                    assert!(n.comment.is_none() && n.issue.is_none(), "{n:?}");
                }
            }

            // The same inbox as an enum: one variant per listed type, the rest `Other`.
            let inbox = client
                .notifications::<Inbox>()
                .first(10)
                .send()
                .await
                .unwrap();
            for n in &inbox.nodes {
                match n {
                    Inbox::IssueNotification(n) => assert!(!n.id.is_empty(), "{n:?}"),
                    Inbox::Project(n) => assert!(!n.id.is_empty(), "{n:?}"),
                    Inbox::Other => {}
                }
            }
        })
    }

    // ── Comment Update ────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comment_update_changes_body() {
        block_on(async {
            use lineark_sdk::generated::inputs::{
                CommentCreateInput, CommentUpdateInput, IssueCreateInput,
            };

            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create an issue to comment on.
            let issue_input = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK comment_update_changes_body {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let issue_entity = retry_create(|| {
                let issue_input = issue_input.clone();
                async { client.issue_create::<Issue>(issue_input).await }
            })
            .await;
            let issue_id = issue_entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Create a comment with the original body.
            let comment_input = CommentCreateInput {
                body: Some("Original body".to_string()).into(),
                issue_id: Some(issue_id.clone()).into(),
                ..Default::default()
            };
            let comment_entity = retry_create(|| {
                let comment_input = comment_input.clone();
                async { client.comment_create::<Comment>(comment_input).await }
            })
            .await;
            let comment_id = comment_entity.id.clone().unwrap();
            assert_eq!(comment_entity.body.as_deref(), Some("Original body"));

            // Update the comment body.
            let update_input = CommentUpdateInput {
                body: Some("Updated body".to_string()).into(),
                ..Default::default()
            };
            let updated = client
                .comment_update::<Comment>(update_input, comment_id)
                .send()
                .await
                .unwrap();
            assert_eq!(updated.body.as_deref(), Some("Updated body"));

            // Clean up: permanently delete the issue (cascades the comment).
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comment_resolve_and_unresolve() {
        block_on(async {
            use lineark_sdk::generated::inputs::{CommentCreateInput, IssueCreateInput};

            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create an issue to comment on.
            let issue_input = IssueCreateInput {
                title: Some(format!(
                    "[test] SDK comment_resolve_and_unresolve {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let issue_entity = retry_create(|| {
                let issue_input = issue_input.clone();
                async { client.issue_create::<Issue>(issue_input).await }
            })
            .await;
            let issue_id = issue_entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Create a comment.
            let comment_input = CommentCreateInput {
                body: Some("Thread to resolve".to_string()).into(),
                issue_id: Some(issue_id.clone()).into(),
                ..Default::default()
            };
            let comment_entity = retry_create(|| {
                let comment_input = comment_input.clone();
                async { client.comment_create::<Comment>(comment_input).await }
            })
            .await;
            let comment_id = comment_entity.id.clone().unwrap();
            assert!(
                comment_entity.resolved_at.is_none(),
                "new comment should not be resolved"
            );

            // Resolve the comment thread.
            let resolved = client
                .comment_resolve::<Comment>(comment_id.clone())
                .send()
                .await
                .unwrap();
            assert!(
                resolved.resolved_at.is_some(),
                "comment should have resolvedAt after resolve"
            );

            // Unresolve the comment thread.
            let unresolved = client
                .comment_unresolve::<Comment>(comment_id)
                .await
                .unwrap();
            assert!(
                unresolved.resolved_at.is_none(),
                "comment should not have resolvedAt after unresolve"
            );

            // Clean up: permanently delete the issue.
            client
                .issue_delete::<Issue>(issue_id)
                .permanently_delete(true)
                .send()
                .await
                .unwrap();
        })
    }

    // ── Issue VCS Branch Search ─────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_vcs_branch_search_found() {
        block_on(async {
            use lineark_sdk::generated::inputs::IssueCreateInput;

            let client = test_client();
            let team = create_test_team(&client).await;
            let team_id = team.id.clone();

            // Create an issue so we can look up its branchName.
            let uid = &uuid::Uuid::new_v4().to_string()[..8];
            let input = IssueCreateInput {
                title: Some(format!("[test] SDK branch search {uid}")).into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue_id.clone(),
            };

            // Read the issue to get its branchName field.
            let branch_name = entity
                .branch_name
                .clone()
                .expect("newly created issue should have a branchName");

            let result = client
                .issue_vcs_branch_search::<Issue>(branch_name)
                .await
                .unwrap();

            assert!(result.is_some(), "should find issue by branch name");
            let found = result.unwrap();
            assert_eq!(found.id, Some(issue_id));
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issue_vcs_branch_search_not_found() {
        block_on(async {
            let client = test_client();

            let result = client
                .issue_vcs_branch_search::<Issue>("nonexistent-branch-xyz-999".to_string())
                .await
                .unwrap();

            assert!(
                result.is_none(),
                "should return None for nonexistent branch"
            );
        })
    }

    // ── Error handling ──────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn invalid_token_returns_auth_error() {
        block_on(async {
            let client = Client::from_token("lin_api_invalid_token_12345").unwrap();
            let err = client
                .whoami::<User>()
                .await
                .expect_err("invalid token should produce an error");
            assert!(
                matches!(err, lineark_sdk::LinearError::Authentication { .. }),
                "expected Authentication, got: {err:?}"
            );
            assert_eq!(err.code(), Some("AUTHENTICATION_ERROR"), "{err:?}");
        })
    }

    // ── Rate limits ──────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn rate_limit_headers_are_exposed() {
        block_on(async {
            let client = test_client();
            client.whoami::<User>().await.unwrap();
            let info = client
                .last_rate_limit()
                .expect("Linear sends rate-limit headers");
            let soon = chrono::Utc::now() + chrono::Duration::hours(2);
            for (what, budget) in [("requests", info.requests), ("complexity", info.complexity)] {
                let budget = budget.unwrap_or_else(|| panic!("no {what} budget: {info:?}"));
                assert!(budget.limit > 0, "{what}: {budget:?}");
                let reset = budget
                    .reset_at
                    .unwrap_or_else(|| panic!("no {what} reset: {budget:?}"));
                assert!(reset <= soon, "{what} resets within 2 hours: {reset}");
            }
            assert!(info.query_complexity.is_some(), "{info:?}");
        })
    }

    // ── OAuth app (client credentials) ───────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_app_credentials)]
    fn client_credentials_lifecycle() {
        block_on(async {
            use lineark_sdk::{ClientCredentials, LinearError, TokenProvider};
            use std::sync::Arc;
            let (id, secret) = test_app_credentials();
            // `admin` isn't allowed for app actors: the narrower set is the fallback.
            let auth = Arc::new(
                ClientCredentials::new(id, secret, ["read", "write", "admin"])
                    .or_scopes(["read", "write"]),
            );
            // Revokes whatever token is cached, even when an assert below panics.
            struct RevokeOnDrop(Arc<ClientCredentials>);
            impl Drop for RevokeOnDrop {
                fn drop(&mut self) {
                    let auth = self.0.clone();
                    let _ =
                        std::thread::spawn(move || block_on(async move { auth.revoke().await }))
                            .join();
                }
            }
            let _revoke = RevokeOnDrop(auth.clone());
            let client = Client::from_token_provider(auth.clone()).unwrap();

            let me = client.whoami::<User>().await.unwrap();
            assert_eq!(me.app, Some(true), "the token acts as the app");
            let scopes = auth.granted_scopes().expect("a token was fetched");
            assert!(!scopes.iter().any(|s| s == "admin"), "{scopes:?}");

            // A revoked token is refused.
            let old = auth.credential().await.unwrap();
            auth.revoke().await.unwrap();
            // Revocation may take a moment to propagate.
            let stale = Client::from_oauth_token(old.secret()).unwrap();
            let mut refused = None;
            for wait in [0, 2, 5, 10] {
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                match stale.whoami::<User>().await {
                    Err(LinearError::Authentication { .. }) => {
                        refused = Some(());
                        break;
                    }
                    other => eprintln!("revoked token not refused yet: {other:?}"),
                }
            }
            assert!(refused.is_some(), "a revoked token must be refused");

            // The provider fetches a new one, and the test revokes it too.
            client.whoami::<User>().await.unwrap();
            assert_ne!(auth.credential().await.unwrap(), old);
            auth.revoke().await.unwrap();
        })
    }

    // ── Operations for apps (#221) ──────────────────────────────────────────

    /// A team and an issue in it, both guarded: the issue (and everything on it,
    /// comments, reactions, attachments) goes before the team.
    async fn team_with_issue(client: &Client, what: &str) -> (TestTeam, String, IssueGuard) {
        use lineark_sdk::generated::inputs::IssueCreateInput;

        let team = create_test_team(client).await;
        let input = IssueCreateInput {
            title: Some(format!(
                "[test] SDK {what} {}",
                &uuid::Uuid::new_v4().to_string()[..8]
            ))
            .into(),
            team_id: team.id.clone(),
            priority: Some(4).into(),
            ..Default::default()
        };
        let issue = retry_create(|| {
            let input = input.clone();
            async { client.issue_create::<Issue>(input).await }
        })
        .await;
        let issue_id = issue.id.clone().unwrap();
        let guard = IssueGuard {
            token: test_token(),
            id: issue_id.clone(),
        };
        (team, issue_id, guard)
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn reaction_create_and_delete_on_comment() {
        block_on(async {
            use lineark_sdk::generated::inputs::{CommentCreateInput, ReactionCreateInput};
            use lineark_sdk::GraphQLFields;

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Reaction)]
            struct ReactionRow {
                id: String,
                emoji: String,
            }

            let client = test_client();
            // Guards drop in reverse order: the issue (with its comment and
            // reaction) before the team.
            let (_team, issue_id, _issue_guard) =
                team_with_issue(&client, "reaction_create_and_delete_on_comment").await;

            let comment_input = CommentCreateInput {
                body: Some("[test] a comment to react to".to_string()).into(),
                issue_id: Some(issue_id).into(),
                ..Default::default()
            };
            let comment = retry_create(|| {
                let mut input = comment_input.clone();
                input.id = Some(uuid::Uuid::new_v4().to_string()).into();
                async { client.comment_create::<Comment>(input).await }
            })
            .await;
            let comment_id = comment.id.expect("comment id");

            // A fresh client-chosen id per attempt (pillar 2).
            let reaction = retry_create(|| {
                let input = ReactionCreateInput {
                    id: Some(uuid::Uuid::new_v4().to_string()).into(),
                    emoji: "eyes".to_string(),
                    comment_id: Some(comment_id.clone()).into(),
                    ..Default::default()
                };
                async { client.reaction_create::<ReactionRow>(input).await }
            })
            .await;
            assert_eq!(reaction.emoji, "eyes");

            // Retried on transient errors (pillar 3).
            let deleted = retry_search(
                || client.reaction_delete(reaction.id.clone()),
                |p| p.success.unwrap_or(false),
            )
            .await;
            assert!(deleted.is_some(), "reactionDelete never succeeded");
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn attachment_link_url_then_delete() {
        block_on(async {
            use lineark_sdk::GraphQLFields;

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Attachment)]
            struct AttachmentRow {
                id: String,
                url: String,
            }

            let client = test_client();
            let (_team, issue_id, _issue_guard) =
                team_with_issue(&client, "attachment_link_url_then_delete").await;

            // A URL no other test links, and a fresh id per attempt (pillar 2).
            let suffix = &uuid::Uuid::new_v4().to_string()[..8];
            let url = format!("https://example.com/lineark-test/{suffix}");
            let attachment = retry_create(|| {
                client
                    .attachment_link_url::<AttachmentRow>(url.clone(), issue_id.clone())
                    .title(format!("[test] link {suffix}"))
                    .id(uuid::Uuid::new_v4().to_string())
                    .send()
            })
            .await;
            assert_eq!(attachment.url, url);

            // Looked up by URL, once Linear has indexed it.
            let found = retry_search(
                || {
                    client
                        .attachments_for_url::<AttachmentRow>(url.clone())
                        .first(10)
                        .send()
                },
                |page| page.nodes.iter().any(|a| a.id == attachment.id),
            )
            .await;
            assert!(found.is_some(), "attachmentsForURL never returned {url}");

            // Retried on transient errors (pillar 3).
            let deleted = retry_search(
                || client.attachment_delete(attachment.id.clone()),
                |p| p.success.unwrap_or(false),
            )
            .await;
            assert!(deleted.is_some(), "attachmentDelete never succeeded");
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn project_update_create_and_read() {
        block_on(async {
            use lineark_sdk::generated::inputs::{ProjectCreateInput, ProjectUpdateCreateInput};
            use lineark_sdk::GraphQLFields;

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = Project)]
            struct ProjectRow {
                id: String,
            }

            #[derive(Debug, serde::Deserialize, GraphQLFields)]
            #[graphql(full_type = ProjectUpdate)]
            struct ProjectUpdateRow {
                id: String,
                body: String,
            }

            let client = test_client();
            let team = create_test_team(&client).await;

            let input = ProjectCreateInput {
                name: format!(
                    "[test] SDK project_update_create_and_read {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ),
                team_ids: vec![team.id.clone()],
                ..Default::default()
            };
            let project = retry_create(|| {
                let mut input = input.clone();
                input.id = Some(uuid::Uuid::new_v4().to_string()).into();
                client.project_create::<ProjectRow>(input).send()
            })
            .await;
            // Deleting the project takes its updates with it.
            let _project_guard = ProjectGuard {
                token: test_token(),
                id: project.id.clone(),
            };

            let body = format!(
                "[test] status update {}",
                &uuid::Uuid::new_v4().to_string()[..8]
            );
            let update = retry_create(|| {
                let input = ProjectUpdateCreateInput {
                    id: Some(uuid::Uuid::new_v4().to_string()).into(),
                    body: Some(body.clone()).into(),
                    project_id: project.id.clone(),
                    ..Default::default()
                };
                async {
                    client
                        .project_update_create::<ProjectUpdateRow>(input)
                        .await
                }
            })
            .await;
            assert_eq!(update.body, body);

            // The `projectUpdate` query, renamed to keep `project_update` for the mutation.
            let read = retry_search(
                || {
                    client
                        .project_update_by_id::<ProjectUpdateRow>(update.id.clone())
                        .send()
                },
                |_| true,
            )
            .await
            .expect("projectUpdate never returned the update");
            assert_eq!(read.id, update.id);
            assert_eq!(read.body, body);

            // And in the project's updates (`project(id) { projectUpdates }`).
            let listed = retry_search(
                || {
                    client
                        .project_updates_of_project::<ProjectUpdateRow>(project.id.clone())
                        .first(50)
                        .send()
                },
                |page| page.nodes.iter().any(|u| u.id == update.id),
            )
            .await;
            assert!(
                listed.is_some(),
                "project.projectUpdates never listed {}",
                update.id
            );
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn notifications_inbox_reads() {
        block_on(async {
            // Read-only: the inbox may be empty.
            let client = test_client();
            let page = client
                .notifications::<Notification>()
                .first(10)
                .send()
                .await
                .unwrap();
            assert!(page.nodes.len() <= 10);
            if let Some(id) = page.nodes.first().and_then(|n| n.id.clone()) {
                let one = client
                    .notification::<Notification>(id.clone())
                    .await
                    .unwrap();
                assert_eq!(one.id.as_deref(), Some(id.as_str()));
                assert!(one.typename.is_some(), "{one:?}");
            }
        })
    }

    // ── Error classification ─────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn unknown_issue_is_not_found() {
        block_on(async {
            let client = test_client();
            let err = client
                .issue::<Issue>("NOPE-999999".to_string())
                .await
                .expect_err("an unknown issue must be an error");
            assert!(err.is_not_found(), "expected not found, got: {err:?}");
            assert_eq!(err.code(), Some("INPUT_ERROR"), "{err:?}");
            assert!(err.user_message().is_some(), "{err:?}");
        })
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn invalid_field_is_structured_graphql_error() {
        block_on(async {
            let client = test_client();
            let err = client
                .execute::<serde_json::Value>(
                    "query { viewer { idd } }",
                    serde_json::json!({}),
                    "viewer",
                )
                .await
                .expect_err("an invalid field must be an error");
            assert!(
                matches!(err, lineark_sdk::LinearError::GraphQL { status: 400, .. }),
                "expected GraphQL with status 400, got: {err:?}"
            );
            assert_eq!(err.code(), Some("GRAPHQL_VALIDATION_FAILED"), "{err:?}");
        })
    }

    // ── Batches ─────────────────────────────────────────────────────────────

    /// One batch reads the viewer, a fresh issue and a page of teams (#222). The
    /// one-request property is proven offline (`batch_sends_one_request_with_aliases`):
    /// the rate-limit budget is shared with every client of the user, so its
    /// numbers can't show it here.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn batch_reads_viewer_and_issue() {
        block_on(async {
            use lineark_sdk::generated::inputs::IssueCreateInput;

            #[derive(Debug, serde::Deserialize, lineark_sdk::GraphQLFields)]
            #[graphql(full_type = User)]
            struct BatchMe {
                id: String,
            }

            #[derive(Debug, serde::Deserialize, lineark_sdk::GraphQLFields)]
            #[graphql(full_type = Issue)]
            struct BatchIssue {
                id: String,
                title: String,
            }

            #[derive(Debug, serde::Deserialize, lineark_sdk::GraphQLFields)]
            #[graphql(full_type = Team)]
            struct BatchTeam {
                id: String,
            }

            let client = test_client();
            let team = create_test_team(&client).await;
            let title = format!("[test] batch {}", &uuid::Uuid::new_v4().to_string()[..8]);
            let input = IssueCreateInput {
                title: Some(title.clone()).into(),
                team_id: team.id.clone(),
                ..Default::default()
            };
            let issue = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<BatchIssue>(input).await }
            })
            .await;
            let _issue_guard = IssueGuard {
                token: test_token(),
                id: issue.id.clone(),
            };
            let viewer = client.whoami::<BatchMe>().await.unwrap();

            // A fresh issue may not be readable at once: retry the whole batch.
            let (me, read, teams) = retry_search(
                || async {
                    let mut batch = client.query_batch();
                    let me = batch.add(client.whoami::<BatchMe>());
                    let read = batch.add(client.issue::<BatchIssue>(issue.id.clone()));
                    let teams = batch.add(client.teams::<BatchTeam>().first(1));
                    let mut out = batch.send().await?;
                    Ok((out.take(me)?, out.take(read)?, out.take(teams)?))
                },
                |(_, read, _)| read.id == issue.id,
            )
            .await
            .expect("the batch should read the new issue");
            assert_eq!(me.id, viewer.id);
            assert_eq!(read.id, issue.id);
            assert!(read.title.starts_with("[test] batch "), "{read:?}");
            assert_eq!(teams.nodes.len(), 1, "{teams:?}");
            assert!(!teams.nodes[0].id.is_empty());
        })
    }
}
