use std::fmt::Display;

use colored::Colorize;
use lineark_sdk::{Connection, GraphQLFields};
use serde::{Deserialize, Serialize};
use std::io::IsTerminal;
use tabled::settings::Style;
use tabled::{Table, Tabled};

/// Output format selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Human,
    Json,
}

/// Determine the output format based on the user's choice and terminal detection.
pub fn resolve_format(format: Option<Format>) -> Format {
    match format {
        Some(f) => f,
        None => {
            if std::io::stdout().is_terminal() {
                Format::Human
            } else {
                Format::Json
            }
        }
    }
}

/// Print data in the resolved format.
/// `T` must implement both `Serialize` (for JSON) and `Tabled` (for human output).
pub fn print_table<T: Serialize + Tabled>(items: &[T], format: Format) {
    match format {
        Format::Json => {
            println!("{}", serde_json::to_string_pretty(items).unwrap());
        }
        Format::Human => {
            if items.is_empty() {
                println!("No results.");
                return;
            }
            println!("{}", render_table(items));
        }
    }
}

/// The human table of `items`: a header row from the `Tabled` field names, no borders.
pub fn render_table<T: Tabled>(items: &[T]) -> String {
    Table::new(items).with(Style::blank()).to_string()
}

/// Print a single item, adding the paths of any backups written before the update
/// (e.g. `"backup": "<path>"`) so the caller knows where the old text went.
pub fn print_one_with_backups<T: Serialize>(
    item: &T,
    backups: &[(&str, Option<std::path::PathBuf>)],
    format: Format,
) {
    let mut value = serde_json::to_value(item).unwrap();
    if let Some(obj) = value.as_object_mut() {
        for (key, path) in backups {
            if let Some(path) = path {
                obj.insert(
                    (*key).to_string(),
                    serde_json::Value::String(path.display().to_string()),
                );
            }
        }
    }
    print_one(&value, format);
}

/// Print a single item in the resolved format.
pub fn print_one<T: Serialize>(item: &T, format: Format) {
    match format {
        Format::Json => {
            println!("{}", serde_json::to_string_pretty(item).unwrap());
        }
        Format::Human => {
            let value = serde_json::to_value(item).unwrap();
            print_value_human(&value, 0);
        }
    }
}

/// What a delete command prints from a delete mutation's payload: its `success`
/// and `entityId` (Linear's `lastSyncId` is left out).
pub fn delete_result(success: Option<bool>, entity_id: Option<String>) -> serde_json::Value {
    serde_json::json!({ "success": success, "entityId": entity_id })
}

/// Display helper for `Option<T>` fields in `#[derive(Tabled)]` structs.
///
/// Usage: `#[tabled(display = "output::display_opt")]`
pub fn display_opt<T: Display>(o: &Option<T>) -> String {
    match o {
        Some(v) => v.to_string(),
        None => String::new(),
    }
}

fn print_value_human(value: &serde_json::Value, indent: usize) {
    let pad = "  ".repeat(indent);
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map {
                match val {
                    serde_json::Value::Null => {}
                    serde_json::Value::Object(_) => {
                        println!("{}{}:", pad, key.bold().cyan());
                        print_value_human(val, indent + 1);
                    }
                    serde_json::Value::Array(arr) => {
                        println!("{}{}:", pad, key.bold().cyan());
                        for item in arr {
                            print_value_human(item, indent + 1);
                            println!("{}  ---", pad);
                        }
                    }
                    _ => {
                        let display = match val {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        println!("{}{}: {}", pad, key.bold().cyan(), display);
                    }
                }
            }
        }
        serde_json::Value::String(s) => println!("{}{}", pad, s),
        other => println!("{}{}", pad, other),
    }
}

/// A nested connection printed as its plain node array, so every list lineark prints
/// is a JSON array (`.comments[]`), not `{ "nodes": [...] }`. Selects and keeps the
/// connection's `pageInfo` too. Its selection, arguments and full type are the
/// connection's (`#[graphql(transparent)]`).
#[derive(Debug, Clone, Deserialize, GraphQLFields)]
#[serde(transparent)]
#[graphql(transparent)]
pub struct Nodes<T>(pub Connection<T>);

// By hand: the derive would require `T: Default`.
impl<T> Default for Nodes<T> {
    fn default() -> Self {
        Self(Connection::default())
    }
}

impl<T: Serialize> Serialize for Nodes<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.nodes.serialize(serializer)
    }
}

/// Stderr notes for the lists of a single-entity read that Linear cut at
/// [`NESTED_LIST_PAGE`]: `Note: showing the first 250 comments of ENG-1.`, one per
/// `(name, has_next_page)` with `has_next_page` true.
pub fn truncation_notes(entity: &str, lists: &[(&str, bool)]) -> Vec<String> {
    lists
        .iter()
        .filter(|(_, cut)| *cut)
        .map(|(name, _)| format!("Note: showing the first {NESTED_LIST_PAGE} {name} of {entity}."))
        .collect()
}

/// Whether a nested list has more entries than were fetched.
pub fn is_cut<T>(list: &Option<Nodes<T>>) -> bool {
    list.as_ref().is_some_and(|l| l.0.page_info.has_next_page)
}

/// The page size of the nested lists in single-entity reads (`issues read`,
/// `projects read`, `teams read`): the `first = 250` in their
/// `#[graphql(nested, args(first = 250))]`.
pub const NESTED_LIST_PAGE: usize = 250;

#[cfg(test)]
mod tests {
    use super::*;
    use lineark_sdk::generated::types::{Issue, IssueLabel};

    #[derive(Debug, Deserialize, lineark_sdk::GraphQLFields)]
    #[graphql(full_type = IssueLabel)]
    #[allow(dead_code)]
    struct LabelRow {
        name: Option<String>,
    }

    #[derive(Debug, Deserialize, lineark_sdk::GraphQLFields)]
    #[graphql(full_type = Issue)]
    #[allow(dead_code)]
    struct Row {
        id: Option<String>,
        #[graphql(nested, args(first = 3))]
        labels: Connection<LabelRow>,
    }

    #[test]
    fn nodes_forwards_nested_arguments() {
        let nodes = <Nodes<Row> as GraphQLFields>::arguments();
        assert!(!nodes.is_empty());
        assert_eq!(nodes, <Connection<Row> as GraphQLFields>::arguments());
        assert_eq!(nodes[0].value, 3);
        assert_eq!(
            <Nodes<Row> as GraphQLFields>::selection(),
            <Connection<Row> as GraphQLFields>::selection()
        );
    }

    #[derive(Tabled)]
    struct TableRow {
        id: String,
        #[tabled(rename = "status")]
        state: &'static str,
        #[tabled(skip)]
        #[allow(dead_code)]
        hidden: u8,
        #[tabled(display = "display_opt")]
        priority: Option<f64>,
        title: String,
    }

    /// Pins the human table text byte for byte: tabled upgrades must not change it.
    #[test]
    fn render_table_is_stable() {
        let rows = [
            TableRow {
                id: "ENG-1".into(),
                state: "In Progress",
                hidden: 0,
                priority: Some(2.0),
                title: "Fix the login bug".into(),
            },
            TableRow {
                id: "ENG-12345".into(),
                state: "",
                hidden: 1,
                priority: None,
                title: "Ünïcödé, 日本語 and 🚀 emoji".into(),
            },
            TableRow {
                id: "ENG-3".into(),
                state: "Done",
                hidden: 2,
                priority: Some(0.5),
                title: "two\nlines".into(),
            },
        ];
        assert_eq!(
            render_table(&rows),
            concat!(
                " id          status        priority   title                        \n",
                " ENG-1       In Progress   2          Fix the login bug            \n",
                " ENG-12345                            Ünïcödé, 日本語 and 🚀 emoji \n",
                " ENG-3       Done          0.5        two                          \n",
                "                                      lines                        ",
            )
        );
    }

    #[test]
    fn truncation_notes_only_for_cut_lists() {
        assert_eq!(
            truncation_notes("ENG-1", &[("comments", true), ("attachments", false)]),
            ["Note: showing the first 250 comments of ENG-1."]
        );
        assert!(truncation_notes("ENG-1", &[("comments", false)]).is_empty());
    }
}
