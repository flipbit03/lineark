use clap::Args;
use lineark_sdk::generated::inputs::{DocumentCreateInput, DocumentFilter, DocumentUpdateInput};
use lineark_sdk::generated::types::Document;
use lineark_sdk::{Client, GraphQLFields};
use serde::{Deserialize, Serialize};
use tabled::Tabled;

use super::helpers::{read_text_arg, resolve_issue_id, resolve_project_id};
use crate::output::{self, Format};

/// Manage documents.
#[derive(Debug, Args)]
pub struct DocumentsCmd {
    #[command(subcommand)]
    pub action: DocumentsAction,
}

#[derive(Debug, clap::Subcommand)]
pub enum DocumentsAction {
    /// List documents in the workspace
    ///
    /// Examples:
    ///   lineark documents list
    ///   lineark documents list --project "My Project"
    ///   lineark documents list --issue ENG-123
    #[command(verbatim_doc_comment)]
    List {
        /// Maximum number of documents to return (max 250).
        #[arg(long, default_value = "50", value_parser = clap::value_parser!(i64).range(1..=250))]
        limit: i64,
        /// Filter by project name or UUID.
        #[arg(long)]
        project: Option<String>,
        /// Filter by issue identifier (e.g., ENG-123) or UUID.
        #[arg(long)]
        issue: Option<String>,
    },
    /// Read a specific document by ID (includes content).
    Read {
        /// Document UUID.
        id: String,
    },
    /// Create a new document
    ///
    /// Examples:
    ///   lineark documents create --title "Design Doc" --content "# Overview\n..."
    ///   lineark documents create --title "Spec" --content "Details" --project "My Project"
    #[command(verbatim_doc_comment)]
    Create {
        /// Document title.
        #[arg(long)]
        title: String,
        /// Document content in markdown format. Use - to read from stdin.
        #[arg(long)]
        content: Option<String>,
        /// Related project name or UUID.
        #[arg(long)]
        project: Option<String>,
        /// Related issue identifier (e.g., ENG-123) or UUID.
        #[arg(long)]
        issue: Option<String>,
    },
    /// Update an existing document
    ///
    /// Examples:
    ///   lineark documents update DOC-UUID --title "New Title"
    ///   lineark documents update DOC-UUID --content "Updated content"
    ///
    /// Backups: before replacing the content, lineark saves the current text to
    /// ~/.local/state/lineark/backups/document/DOC-UUID/UTC-TIME.md (or under
    /// $XDG_STATE_HOME / $LINEARK_BACKUP_DIR; newest 50 kept, files are private)
    /// and prints the path as "backup". LINEARK_NO_BACKUP=1 turns this off.
    /// Restore: lineark documents update DOC-UUID --content - < BACKUP-FILE
    #[command(verbatim_doc_comment)]
    Update {
        /// Document UUID.
        id: String,
        /// New title.
        #[arg(long)]
        title: Option<String>,
        /// New content in markdown format. Use - to read from stdin.
        #[arg(long)]
        content: Option<String>,
    },
    /// Delete (trash) a document.
    Delete {
        /// Document UUID.
        id: String,
    },
}

// ── Lean types ───────────────────────────────────────────────────────────────

/// Lean document type for list views — avoids fetching contentState and other noise.
#[derive(Debug, Clone, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Document)]
#[serde(rename_all = "camelCase", default)]
struct DocumentSummary {
    pub id: Option<String>,
    pub title: Option<String>,
    pub url: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Lean result type for document mutations.
#[derive(Debug, Default, Serialize, Deserialize, GraphQLFields)]
#[graphql(full_type = Document)]
#[serde(rename_all = "camelCase", default)]
struct DocumentRef {
    id: Option<String>,
    title: Option<String>,
    slug_id: Option<String>,
}

// ── List row ─────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Tabled)]
struct DocumentRow {
    id: String,
    title: String,
    url: String,
    updated_at: String,
}

impl From<&DocumentSummary> for DocumentRow {
    fn from(d: &DocumentSummary) -> Self {
        Self {
            id: d.id.clone().unwrap_or_default(),
            title: d.title.clone().unwrap_or_default(),
            url: d.url.clone().unwrap_or_default(),
            updated_at: d.updated_at.clone().unwrap_or_default(),
        }
    }
}

/// A document's current content, read right before an update replaces it.
#[derive(Debug, Default, Deserialize, GraphQLFields)]
#[graphql(full_type = Document)]
#[serde(rename_all = "camelCase", default)]
struct DocumentText {
    id: Option<String>,
    content: Option<String>,
}

// ── Command dispatch ─────────────────────────────────────────────────────────

pub async fn run(cmd: DocumentsCmd, client: &Client, format: Format) -> anyhow::Result<()> {
    match cmd.action {
        DocumentsAction::List {
            limit,
            project,
            issue,
        } => {
            let mut query = client.documents::<DocumentSummary>().first(limit);

            // Build filter from --project / --issue flags
            let has_filter = project.is_some() || issue.is_some();
            if has_filter {
                let mut filter_json = serde_json::Map::new();

                if let Some(ref project_name) = project {
                    let project_id = resolve_project_id(client, project_name).await?;
                    filter_json.insert(
                        "project".into(),
                        serde_json::json!({ "id": { "eq": project_id } }),
                    );
                }

                if let Some(ref issue_ident) = issue {
                    let issue_id = resolve_issue_id(client, issue_ident).await?;
                    filter_json.insert(
                        "issue".into(),
                        serde_json::json!({ "id": { "eq": issue_id } }),
                    );
                }

                let filter: DocumentFilter =
                    serde_json::from_value(serde_json::Value::Object(filter_json))
                        .expect("valid DocumentFilter");
                query = query.filter(filter);
            }

            let conn = query.send().await.map_err(|e| anyhow::anyhow!("{}", e))?;

            match format {
                Format::Json => {
                    let json = serde_json::to_string_pretty(&conn.nodes).unwrap_or_default();
                    println!("{json}");
                }
                Format::Human => {
                    let rows: Vec<DocumentRow> = conn.nodes.iter().map(DocumentRow::from).collect();
                    output::print_table(&rows, format);
                }
            }
        }
        DocumentsAction::Read { id } => {
            let doc = client
                .document::<Document>(id)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))?;
            output::print_one(&doc, format);
        }
        DocumentsAction::Create {
            title,
            content,
            project,
            issue,
        } => {
            let content = read_text_arg(content)?;
            let project_id = match project {
                Some(ref name) => Some(resolve_project_id(client, name).await?),
                None => None,
            };
            let issue_id = match issue {
                Some(ref id) => Some(resolve_issue_id(client, id).await?),
                None => None,
            };

            let input = DocumentCreateInput {
                title,
                content: content.into(),
                project_id: project_id.into(),
                issue_id: issue_id.into(),
                ..Default::default()
            };

            let doc = client
                .document_create::<DocumentRef>(input)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))?;

            output::print_one(&doc, format);
        }
        DocumentsAction::Update { id, title, content } => {
            let content = read_text_arg(content)?;
            if title.is_none() && content.is_none() {
                return Err(anyhow::anyhow!(
                    "No update fields provided. Use --title or --content to specify changes."
                ));
            }

            let backup = if content.is_some() && !crate::backup::disabled() {
                let current = client
                    .document::<DocumentText>(id.clone())
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("Could not read the current content to back it up: {e}")
                    })?;
                // Key by the UUID Linear returns, whatever form of id was given.
                let key = current.id.clone().unwrap_or_else(|| id.clone());
                crate::backup::save("document", &key, current.content.as_deref().unwrap_or(""))?
            } else {
                None
            };

            let input = DocumentUpdateInput {
                title: title.into(),
                content: content.into(),
                ..Default::default()
            };

            let doc = client
                .document_update::<DocumentRef>(input, id)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))?;

            output::print_one_with_backups(&doc, &[("backup", backup)], format);
        }
        DocumentsAction::Delete { id } => {
            let doc = client
                .document_delete::<DocumentRef>(None, id)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))?;

            output::print_one(&doc, format);
        }
    }
    Ok(())
}
