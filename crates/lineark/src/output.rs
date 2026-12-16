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
            let table = Table::new(items).with(Style::blank()).to_string();
            println!("{}", table);
        }
    }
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
/// Usage: `#[tabled(display_with = "output::display_opt")]`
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
/// connection's `pageInfo` too.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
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

// By hand: `#[derive(GraphQLFields)]` doesn't support generics.
impl<T> GraphQLFields for Nodes<T>
where
    Connection<T>: GraphQLFields,
{
    type FullType = <Connection<T> as GraphQLFields>::FullType;

    fn selection() -> String {
        <Connection<T> as GraphQLFields>::selection()
    }
}
