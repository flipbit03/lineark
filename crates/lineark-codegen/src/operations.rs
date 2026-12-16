//! `schema/operations.toml`: which root operations codegen generates, and under
//! which names.
//!
//! Every root query and mutation of the schema is generated. The file only holds
//! exceptions:
//!
//! - `[queries]` and `[mutations]`: renames, `viewer = "whoami"` (or
//!   `viewer = { rename = "whoami" }`). An operation without an entry gets the
//!   snake_case of its field name.
//! - `[exclude]`: operations codegen can't express, each with the reason as its
//!   value: `someOperation = "<why codegen can't express it>"`. A name that is
//!   both a query and a mutation is written `"Query.name"` or `"Mutation.name"`.
//! - `[nested]`: renames of nested connection builders (see [`crate::emit_nested`]).
//!
//! [`resolve`] checks the file against the schema: a key that names no root
//! field, a key both renamed and excluded, an operation codegen refuses that
//! isn't excluded, and anything but a rename or a reason are errors.

use crate::parser::{FieldDef, ObjectDef, ParsedSchema};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The operations to generate, from `operations.toml` and the schema.
#[derive(Debug, Default)]
pub struct Operations {
    /// Root queries to generate: every query not in `[exclude]`.
    pub queries: HashSet<String>,
    /// Root mutations to generate: every mutation not in `[exclude]`.
    pub mutations: HashSet<String>,
    /// `[queries]`: query field → method name.
    pub query_renames: HashMap<String, String>,
    /// `[mutations]`: mutation field → method name.
    pub mutation_renames: HashMap<String, String>,
    /// `[nested]`: `root.field` → method name.
    pub nested_renames: HashMap<String, String>,
    /// `[exclude]`, as (`Query.name` or `Mutation.name`, reason), sorted.
    pub excluded: Vec<(String, String)>,
    /// Excluded operations codegen could express now, as `Query.name` or
    /// `Mutation.name`: their entries may be stale.
    pub expressible_excluded: Vec<String>,
}

const SECTIONS: &[&str] = &["queries", "mutations", "exclude", "nested"];

/// Read `operations.toml` (`text`) against `schema`. Errors name the offending
/// key and what to do.
pub fn resolve(text: &str, schema: &ParsedSchema) -> Result<Operations, String> {
    let doc: toml::Table = text
        .parse()
        .map_err(|e| format!("operations.toml doesn't parse: {e}"))?;
    for key in doc.keys() {
        if !SECTIONS.contains(&key.as_str()) {
            return Err(format!(
                "operations.toml: unknown section [{key}]; sections are [queries], [mutations], [exclude] and [nested]"
            ));
        }
    }
    let query_names: HashSet<&str> = schema
        .query_fields
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    let mutation_names: HashSet<&str> = schema
        .mutation_fields
        .iter()
        .map(|f| f.name.as_str())
        .collect();

    let query_renames = renames(&doc, "queries", "query", &query_names)?;
    let mutation_renames = renames(&doc, "mutations", "mutation", &mutation_names)?;
    let nested_renames = nested_renames(&doc)?;

    // [exclude], keyed by `Query.name` / `Mutation.name`.
    let mut excluded: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in section(&doc, "exclude")? {
        let reason = match value {
            toml::Value::String(s) if !s.trim().is_empty() => s.clone(),
            _ => {
                return Err(format!(
                    "operations.toml [exclude] '{key}': the value is the reason codegen can't express it, a non-empty string"
                ))
            }
        };
        let (root, name) = match key.split_once('.') {
            Some(("Query", name)) => ("Query", name),
            Some(("Mutation", name)) => ("Mutation", name),
            Some(_) => {
                return Err(format!(
                    "operations.toml [exclude] '{key}': a qualified key is \"Query.<name>\" or \"Mutation.<name>\""
                ))
            }
            None => match (
                query_names.contains(key.as_str()),
                mutation_names.contains(key.as_str()),
            ) {
                (true, true) => {
                    return Err(format!(
                        "operations.toml [exclude] '{key}' is both a query and a mutation; write \"Query.{key}\" or \"Mutation.{key}\""
                    ))
                }
                (false, true) => ("Mutation", key.as_str()),
                (true, false) => ("Query", key.as_str()),
                (false, false) => {
                    return Err(format!(
                        "operations.toml [exclude] key '{key}' names no root query or mutation in the schema"
                    ))
                }
            },
        };
        let (names, renamed, section_name) = if root == "Query" {
            (&query_names, &query_renames, "queries")
        } else {
            (&mutation_names, &mutation_renames, "mutations")
        };
        if !names.contains(name) {
            return Err(format!(
                "operations.toml [exclude] key '{key}' names no root {} in the schema",
                root.to_lowercase()
            ));
        }
        if renamed.contains_key(name) {
            return Err(format!(
                "operations.toml: '{name}' is both renamed in [{section_name}] and in [exclude]; an excluded operation has no method to rename"
            ));
        }
        if excluded.insert(format!("{root}.{name}"), reason).is_some() {
            return Err(format!(
                "operations.toml [exclude]: '{name}' is listed twice"
            ));
        }
    }

    // Every operation not excluded is generated; one codegen refuses must be excluded.
    let object_map: HashMap<&str, &ObjectDef> = schema
        .objects
        .iter()
        .map(|o| (o.name.as_str(), o))
        .collect();
    let mut refused = Vec::new();
    let mut expressible_excluded = Vec::new();
    let mut ops = Operations::default();
    let roots: [(&str, &[FieldDef]); 2] = [
        ("Query", &schema.query_fields),
        ("Mutation", &schema.mutation_fields),
    ];
    for (root, fields) in roots {
        for field in fields {
            let reason = if root == "Query" {
                crate::emit_queries::unsupported_reason(field, &object_map, &schema.type_kind_map)
            } else {
                crate::emit_mutations::unsupported_reason(field, &object_map, &schema.type_kind_map)
            };
            let key = format!("{root}.{}", field.name);
            match (excluded.contains_key(&key), reason) {
                (true, None) => expressible_excluded.push(key),
                (true, Some(_)) => {}
                (false, Some(reason)) => refused.push(reason),
                (false, None) if root == "Query" => {
                    ops.queries.insert(field.name.clone());
                }
                (false, None) => {
                    ops.mutations.insert(field.name.clone());
                }
            }
        }
    }
    if !refused.is_empty() {
        return Err(format!(
            "codegen can't express {} root operation(s):\n  {}\nAdd each to [exclude] in operations.toml with the reason as its value.",
            refused.len(),
            refused.join("\n  ")
        ));
    }

    ops.query_renames = query_renames;
    ops.mutation_renames = mutation_renames;
    ops.nested_renames = nested_renames;
    ops.excluded = excluded.into_iter().collect();
    ops.expressible_excluded = expressible_excluded;
    Ok(ops)
}

/// A section's table, empty when absent.
fn section<'a>(doc: &'a toml::Table, name: &str) -> Result<&'a toml::Table, String> {
    static EMPTY: std::sync::OnceLock<toml::Table> = std::sync::OnceLock::new();
    match doc.get(name) {
        None => Ok(EMPTY.get_or_init(toml::Table::new)),
        Some(toml::Value::Table(t)) => Ok(t),
        Some(_) => Err(format!("operations.toml: [{name}] must be a table")),
    }
}

/// A rename value: `"name"` or `{ rename = "name" }`.
fn rename_value(section_name: &str, key: &str, value: &toml::Value) -> Result<String, String> {
    let rename = match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Table(t) if t.len() == 1 => {
            t.get("rename").and_then(|v| v.as_str()).map(String::from)
        }
        _ => None,
    };
    rename.filter(|r| !r.is_empty()).ok_or_else(|| {
        format!(
            "operations.toml [{section_name}] '{key}': expected a rename, \"name\" or {{ rename = \"name\" }} \
             (every operation is generated; entries only rename)"
        )
    })
}

/// `[queries]` or `[mutations]`: renames of root fields that exist.
fn renames(
    doc: &toml::Table,
    section_name: &str,
    kind: &str,
    names: &HashSet<&str>,
) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    for (key, value) in section(doc, section_name)? {
        if !names.contains(key.as_str()) {
            return Err(format!(
                "operations.toml [{section_name}] key '{key}' names no root {kind} in the schema"
            ));
        }
        out.insert(key.clone(), rename_value(section_name, key, value)?);
    }
    Ok(out)
}

/// `[nested]`: `"root.field" = "name"`. Keys are checked against the generated
/// pairs by [`crate::emit_nested::emit`].
fn nested_renames(doc: &toml::Table) -> Result<HashMap<String, String>, String> {
    section(doc, "nested")?
        .iter()
        .map(|(key, value)| Ok((key.clone(), rename_value("nested", key, value)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser;

    const SCHEMA: &str = r#"
        type Issue { id: ID! title: String }
        type ProjectUpdate { id: ID! body: String }
        type ProjectUpdatePayload { success: Boolean! projectUpdate: ProjectUpdate }
        type IssuePayload { success: Boolean! issue: Issue }
        type Empty { items: [Issue!]! }
        type Query {
            viewer: Issue!
            issue(id: String!): Issue!
            projectUpdate(id: String!): ProjectUpdate!
            old(id: String!): Issue! @deprecated(reason: "Use `issue`.")
            suggestions(id: String!): Empty!
        }
        type Mutation {
            projectUpdate(id: String!): ProjectUpdatePayload!
            issueCreate(title: String!): IssuePayload!
            ping: Boolean!
        }
    "#;

    /// The test schema needs these entries to pass.
    const BASE: &str = r#"
        [queries]
        projectUpdate = "project_update_by_id"

        [exclude]
        suggestions = "its payload has no scalar fields to select"
        ping = "returns a scalar"
    "#;

    fn schema() -> ParsedSchema {
        parser::parse(SCHEMA)
    }

    #[test]
    fn every_operation_not_excluded_is_generated() {
        let ops = resolve(BASE, &schema()).unwrap();
        let mut queries: Vec<_> = ops.queries.iter().map(String::as_str).collect();
        queries.sort();
        assert_eq!(queries, ["issue", "old", "projectUpdate", "viewer"]);
        let mut mutations: Vec<_> = ops.mutations.iter().map(String::as_str).collect();
        mutations.sort();
        assert_eq!(mutations, ["issueCreate", "projectUpdate"]);
        assert_eq!(ops.query_renames["projectUpdate"], "project_update_by_id");
        assert_eq!(
            ops.excluded,
            [
                ("Mutation.ping".to_string(), "returns a scalar".to_string()),
                (
                    "Query.suggestions".to_string(),
                    "its payload has no scalar fields to select".to_string()
                ),
            ]
        );
        assert!(ops.expressible_excluded.is_empty());
    }

    #[test]
    fn exclude_key_must_name_an_operation() {
        let text = format!("{BASE}\nnope = \"typo\"\n");
        let err = resolve(&text, &schema()).unwrap_err();
        assert_eq!(
            err,
            "operations.toml [exclude] key 'nope' names no root query or mutation in the schema"
        );
        let text = format!("{BASE}\n\"Mutation.issue\" = \"a query, not a mutation\"\n");
        let err = resolve(&text, &schema()).unwrap_err();
        assert_eq!(
            err,
            "operations.toml [exclude] key 'Mutation.issue' names no root mutation in the schema"
        );
    }

    #[test]
    fn rename_key_must_name_an_operation() {
        let text = format!("[mutations]\nissue = \"x\"\n{BASE}");
        let err = resolve(&text, &schema()).unwrap_err();
        assert_eq!(
            err,
            "operations.toml [mutations] key 'issue' names no root mutation in the schema"
        );
    }

    #[test]
    fn rename_and_exclude_conflict_is_an_error() {
        let text = r#"
            [queries]
            projectUpdate = "project_update_by_id"
            suggestions = "suggest"

            [exclude]
            suggestions = "its payload has no scalar fields to select"
            ping = "returns a scalar"
        "#;
        let err = resolve(text, &schema()).unwrap_err();
        assert_eq!(
            err,
            "operations.toml: 'suggestions' is both renamed in [queries] and in [exclude]; an excluded operation has no method to rename"
        );
    }

    #[test]
    fn ambiguous_exclude_key_must_be_qualified() {
        let text = format!("{BASE}\nprojectUpdate = \"x\"\n");
        let err = resolve(&text, &schema()).unwrap_err();
        assert!(err.contains("is both a query and a mutation"), "{err}");
        // Qualified, it excludes only the mutation (the query keeps its rename).
        let text = format!("{BASE}\n\"Mutation.projectUpdate\" = \"x\"\n");
        let ops = resolve(&text, &schema()).unwrap();
        assert!(ops.queries.contains("projectUpdate"));
        assert!(!ops.mutations.contains("projectUpdate"));
        assert_eq!(ops.expressible_excluded, ["Mutation.projectUpdate"]);
    }

    #[test]
    fn refused_operation_must_be_excluded() {
        let text = "[queries]\nprojectUpdate = \"project_update_by_id\"\n";
        let err = resolve(text, &schema()).unwrap_err();
        assert_eq!(
            err,
            "codegen can't express 2 root operation(s):\n  \
             operation 'suggestions' returns 'Empty', which has no scalar fields to select; codegen can't express it yet\n  \
             operation 'ping' returns scalar 'Boolean', which codegen doesn't emit yet (mutations must return an object)\n\
             Add each to [exclude] in operations.toml with the reason as its value."
        );
    }

    #[test]
    #[should_panic(
        expected = "'project_update' is generated by query 'projectUpdate' and mutation 'projectUpdate'; add a rename in operations.toml"
    )]
    fn refused_operation_not_excluded_fails() {
        // A name collision without a rename: both `projectUpdate`s are generated
        // as `project_update`, and codegen refuses.
        let text = r#"
            [exclude]
            suggestions = "its payload has no scalar fields to select"
            ping = "returns a scalar"
        "#;
        let schema = schema();
        let ops = resolve(text, &schema).unwrap();
        crate::emit_operations(
            &schema,
            &ops.queries,
            &ops.query_renames,
            &ops.mutations,
            &ops.mutation_renames,
            &ops.nested_renames,
        );
    }

    #[test]
    fn only_renames_are_accepted() {
        let text = format!("[mutations]\nissueCreate = true\n{BASE}");
        let err = resolve(&text, &schema()).unwrap_err();
        assert!(err.contains("expected a rename"), "{err}");
        assert!(err.contains("every operation is generated"), "{err}");

        let text = format!("[mutations]\nissueCreate = {{ rename = \"create_issue\" }}\n{BASE}");
        let ops = resolve(&text, &schema()).unwrap();
        assert_eq!(ops.mutation_renames["issueCreate"], "create_issue");

        let text = BASE.replace("\"returns a scalar\"", "\"\"");
        let err = resolve(&text, &schema()).unwrap_err();
        assert!(err.contains("non-empty string"), "{err}");
    }

    #[test]
    fn unknown_section_is_an_error() {
        let text = format!("{BASE}\n[subscriptions]\nx = \"y\"\n");
        let err = resolve(&text, &schema()).unwrap_err();
        assert!(err.contains("unknown section [subscriptions]"), "{err}");
    }

    #[test]
    fn deprecated_operation_gets_attribute() {
        let schema = schema();
        let ops = resolve(BASE, &schema).unwrap();
        let out = crate::emit_operations(
            &schema,
            &ops.queries,
            &ops.query_renames,
            &ops.mutations,
            &ops.mutation_renames,
            &ops.nested_renames,
        );
        let queries = out.queries_tokens.to_string();
        let client = out.client_impl_tokens.to_string();
        syn::parse_file(&queries).unwrap();
        syn::parse_file(&client).unwrap();
        let attr = "# [deprecated (note = \"Use `issue`.\")]";
        // The standalone function…
        assert!(
            queries.contains(&format!("{attr} pub async fn old <")),
            "{queries}"
        );
        // …and the Client method, which calls it under `#[allow(deprecated)]`.
        assert!(
            client.contains(&format!("{attr} pub async fn old <")),
            "{client}"
        );
        assert!(
            client.contains("# [allow (deprecated)] crate :: generated :: queries :: old :: < T >"),
            "{client}"
        );
        // Only the deprecated operation.
        assert_eq!(queries.matches("# [deprecated").count(), 1, "{queries}");
        assert_eq!(client.matches("# [deprecated").count(), 1, "{client}");
        assert_eq!(
            client.matches("# [allow (deprecated)]").count(),
            1,
            "{client}"
        );
    }
}
