//! Several generated operations, aliased, in one HTTP request.
//!
//! Every generated method returns a request value: a small struct (or a builder)
//! that implements [`IntoFuture`](std::future::IntoFuture), so
//! `client.issue::<T>(id).await` sends it on its own, and [`Operation`], so a
//! [`Batch`] can take it instead:
//!
//! ```no_run
//! # use lineark_sdk::{Client, Connection, GraphQLFields};
//! # use lineark_sdk::generated::types::{Issue, User};
//! # #[derive(serde::Deserialize, GraphQLFields)]
//! # #[graphql(full_type = User)]
//! # struct Me { id: String }
//! # #[derive(serde::Deserialize, GraphQLFields)]
//! # #[graphql(full_type = Issue)]
//! # struct IssueRow { id: String }
//! # async fn example(client: &Client) -> Result<(), lineark_sdk::LinearError> {
//! let mut batch = client.query_batch();
//! let me = batch.add(client.whoami::<Me>());
//! let recent = batch.add(client.issues::<IssueRow>().first(10));
//! let issue = batch.add(client.issue::<IssueRow>("ENG-1".to_string()));
//! let mut out = batch.send().await?; // one HTTP request
//! let me: Me = out.take(me)?;
//! let recent: Connection<IssueRow> = out.take(recent)?;
//! let issue: IssueRow = out.take(issue)?;
//! # Ok(())
//! # }
//! ```
//!
//! Part `i` is aliased `q{i}`, and its root variables are renamed `$q{i}_<name>`.
//! The variables of nested-field arguments (`$labels_<hash>_first`) are shared
//! between parts and declared once. A nested variable always has an
//! `_<8 hex digits>_` segment between field and argument name, and a schema
//! argument name never contains `_`, so `q0_first` never equals a nested name.
//!
//! A single request goes through the same rendering, with no alias and no prefix,
//! so its document is the one the generated method always sent.

use crate::client::Client;
use crate::document::OperationKind;
use crate::error::{GraphQLError, LinearError, PartialData};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::QueryKind {}
    impl Sealed for super::MutationKind {}
}

/// Whether an [`Operation`] is a query or a mutation: [`QueryKind`] or
/// [`MutationKind`]. A [`Batch`] holds operations of one kind only (GraphQL can't
/// mix them in one document).
pub trait Kind: sealed::Sealed {
    /// `true` for [`MutationKind`]: never resent after a timeout or 5xx.
    #[doc(hidden)]
    const MUTATION: bool;
}

/// The kind of every generated query.
#[derive(Debug, Clone, Copy)]
pub enum QueryKind {}

/// The kind of every generated mutation.
#[derive(Debug, Clone, Copy)]
pub enum MutationKind {}

impl Kind for QueryKind {
    const MUTATION: bool = false;
}

impl Kind for MutationKind {
    const MUTATION: bool = true;
}

fn operation_kind<K: Kind>() -> (OperationKind, &'static str) {
    if K::MUTATION {
        (OperationKind::Mutation, "mutation")
    } else {
        (OperationKind::Query, "query")
    }
}

/// One root field of a document, ready to be sent: its text (without alias), the
/// declarations of the variables it uses and their values.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct Rendered {
    /// `issue(id: $id) { … }`.
    pub field: String,
    /// `$id: String!`, one per variable (root arguments first, then nested ones).
    pub declarations: Vec<String>,
    /// The set variables (an unset optional argument is absent, not `null`).
    pub variables: Map<String, Value>,
}

/// A generated operation, as a value: what a [`Batch`] (or the value's own
/// `IntoFuture`) needs to send it and read its result. Codegen implements it for
/// every request struct and builder; it is not meant to be implemented by hand.
#[doc(hidden)]
pub trait Operation {
    /// [`QueryKind`] or [`MutationKind`].
    type Kind: Kind;
    /// What the operation returns: `T`, `Option<T>`, `Vec<T>`, `Connection<T>`, or
    /// a payload type.
    type Output;
    /// The root field: the response key of a request sent alone.
    const ROOT: &'static str;
    /// The root field's text, with every root variable renamed `<prefix><name>`
    /// (`prefix` is `""` for a request sent alone, `q0_` in a batch), plus the
    /// variables' declarations and values.
    fn render(&self, prefix: &str) -> Rendered;
    /// The result, from the value of the root field (a mutation checks `success`
    /// and extracts its entity here).
    fn decode(value: Value) -> Result<Self::Output, LinearError>;
    /// The part of the root field's value that a partial result keeps, for
    /// [`LinearError::partial_data`]: the value itself (when not `null`), or for a
    /// mutation its entity, for a nested connection the connection.
    fn partial(value: Value) -> Option<Value> {
        Some(value).filter(|v| !v.is_null())
    }
}

/// The future of a request value sent alone: what its `.send()` and `.await`
/// (`IntoFuture`) run. It is `Send` whatever `T` is.
#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct RequestFuture<'a, T> {
    /// The request, up to the root field's value (one future type for every
    /// operation, so the generated code holds no `async` of its own).
    sending: Pin<Box<dyn Future<Output = Result<Value, LinearError>> + Send + 'a>>,
    decode: fn(Value) -> Result<T, LinearError>,
}

impl<'a, T> RequestFuture<'a, T> {
    /// Send `rendered`, the root field of `O`, alone, named `name`. Used by
    /// generated code: the one path of every generated request (`send()`,
    /// `.await`, each page of `all()`/`pages()`).
    pub(crate) fn new<O: Operation<Output = T>>(
        client: &'a Client,
        name: String,
        rendered: Rendered,
    ) -> Self {
        let (kind, keyword) = operation_kind::<O::Kind>();
        Self {
            sending: Box::pin(send_rendered(
                client,
                kind,
                keyword,
                name,
                rendered,
                O::ROOT,
                O::partial,
            )),
            decode: O::decode,
        }
    }
}

impl<T> Future for RequestFuture<'_, T> {
    type Output = Result<T, LinearError>;

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        self.sending
            .as_mut()
            .poll(cx)
            .map(|sent| sent.and_then(self.decode))
    }
}

impl<T> std::fmt::Debug for RequestFuture<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestFuture").finish_non_exhaustive()
    }
}

/// `(a: $<prefix>a, …)` (or `""`) and the `$<prefix>a: Type` declarations of an
/// operation's root arguments. Used by generated code.
pub(crate) fn root_args(prefix: &str, args: &[(&str, &str)]) -> (String, Vec<String>) {
    if args.is_empty() {
        return (String::new(), Vec::new());
    }
    let call: Vec<String> = args
        .iter()
        .map(|(name, _)| format!("{name}: ${prefix}{name}"))
        .collect();
    let declarations = args
        .iter()
        .map(|(name, ty)| format!("${prefix}{name}: {ty}"))
        .collect();
    (format!("({})", call.join(", ")), declarations)
}

/// `query|mutation <name>(<declarations>) { <fields> }`.
fn document(keyword: &str, name: &str, declarations: &[String], fields: &str) -> String {
    let definitions = if declarations.is_empty() {
        String::new()
    } else {
        format!("({})", declarations.join(", "))
    };
    format!("{keyword} {name}{definitions} {{ {fields} }}")
}

/// Send one rendered root field alone, wrapped in
/// `query|mutation <name>(<declarations>) { … }`, through `execute_at` with the
/// root field as data path, and return its value. A partial result keeps
/// `partial(value)`.
async fn send_rendered(
    client: &Client,
    kind: OperationKind,
    keyword: &str,
    name: String,
    rendered: Rendered,
    root: &'static str,
    partial: fn(Value) -> Option<Value>,
) -> Result<Value, LinearError> {
    let query = document(keyword, &name, &rendered.declarations, &rendered.field);
    client
        .execute_at::<Value>(
            kind,
            Some(&name),
            &query,
            Value::Object(rendered.variables),
            &[root],
            0,
        )
        .await
        .map_err(|mut err| {
            if let LinearError::GraphQL { partial: data, .. } = &mut err {
                *data = data
                    .take()
                    .and_then(|p| partial(p.0))
                    .map(|v| Box::new(PartialData(v)));
            }
            err
        })
}

/// A root field's value as `T`.
pub(crate) fn decode<T: DeserializeOwned>(value: Value, root: &str) -> Result<T, LinearError> {
    serde_json::from_value(value)
        .map_err(|e| LinearError::MissingData(format!("Failed to deserialize '{root}': {e}")))
}

/// The connection `field` inside the value of the root lookup `root`.
pub(crate) fn decode_nested<T: DeserializeOwned>(
    value: Value,
    root: &str,
    field: &str,
) -> Result<T, LinearError> {
    let inner = match value {
        Value::Null => {
            return Err(LinearError::MissingData(format!(
                "'{root}' is null in response data"
            )))
        }
        Value::Object(mut map) => map.remove(field),
        _ => None,
    };
    let inner = inner.ok_or_else(|| {
        LinearError::MissingData(format!("No '{field}' in '{root}' in response data"))
    })?;
    serde_json::from_value(inner).map_err(|e| {
        LinearError::MissingData(format!("Failed to deserialize '{root}.{field}': {e}"))
    })
}

/// `value[field]`, when not `null`: the partial result of a nested connection or a
/// mutation's entity.
pub(crate) fn partial_field(value: Value, field: &str) -> Option<Value> {
    value.get(field).cloned().filter(|v| !v.is_null())
}

/// A mutation payload's entity: `success` checked when the payload has it (else
/// [`LinearError::MutationFailed`] with the payload), then `payload[entity]` as `T`.
pub(crate) fn decode_entity<T: DeserializeOwned>(
    payload: Value,
    root: &str,
    entity: &str,
    check_success: bool,
) -> Result<T, LinearError> {
    if check_success && payload.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return Err(LinearError::MutationFailed {
            operation: root.to_string(),
            payload,
        });
    }
    let value = payload
        .get(entity)
        .ok_or_else(|| {
            LinearError::MissingData(format!("No '{entity}' field in '{root}' payload"))
        })?
        .clone();
    serde_json::from_value(value).map_err(|e| {
        LinearError::MissingData(format!(
            "Failed to deserialize '{entity}' from '{root}': {e}"
        ))
    })
}

/// A mutation payload without entity, as its generated type: a present
/// `"success": false` is [`LinearError::MutationFailed`], checked first.
pub(crate) fn decode_payload<T: DeserializeOwned>(
    payload: Value,
    root: &str,
) -> Result<T, LinearError> {
    if payload.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return Err(LinearError::MutationFailed {
            operation: root.to_string(),
            payload,
        });
    }
    decode(payload, root)
}

static NEXT_BATCH_ID: AtomicU64 = AtomicU64::new(1);

/// Several operations of one kind in one HTTP request: from
/// [`Client::query_batch`] or [`Client::mutation_batch`].
///
/// [`add`](Self::add) takes a generated request value (what a generated method
/// returns, before `.await`) and returns a typed [`Handle`];
/// [`send`](Self::send) sends one document and returns a [`BatchResult`], from
/// which each handle [`take`](BatchResult::take)s its part.
///
/// - The batch is sent with the client it came from (its timeout, retries,
///   rate-limit handling, credentials and operation name), whatever client built
///   the request values. It is named `Batch`, or the name set with
///   [`Client::with_operation_name`].
/// - A query batch is retried like a query. A mutation batch is never resent
///   after a timeout or 5xx, like a mutation, and Linear runs its parts in the
///   order they were added.
/// - Linear's complexity limit (10,000 points per request) applies to the whole
///   document: the sum of its parts.
/// - A connection part is one page: paging means one request per page, so
///   `all()` and `pages()` aren't available inside a batch.
pub struct Batch<K> {
    client: Client,
    id: u64,
    fields: Vec<String>,
    declarations: Vec<String>,
    declared: HashSet<String>,
    variables: Map<String, Value>,
    _kind: PhantomData<fn() -> K>,
}

impl<K> std::fmt::Debug for Batch<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Batch")
            .field("parts", &self.fields.len())
            .finish_non_exhaustive()
    }
}

impl<K: Kind> Batch<K> {
    pub(crate) fn new(client: &Client) -> Self {
        Self {
            client: client.clone(),
            id: NEXT_BATCH_ID.fetch_add(1, Ordering::Relaxed),
            fields: Vec::new(),
            declarations: Vec::new(),
            declared: HashSet::new(),
            variables: Map::new(),
            _kind: PhantomData,
        }
    }

    /// Add an operation (a generated request value, not awaited) and return the
    /// handle of its result. Adding a mutation to a query batch, or a query to a
    /// mutation batch, doesn't compile.
    ///
    /// # Panics
    ///
    /// If one nested-argument variable (`$labels_<hash>_first`) gets two
    /// different values from two parts. Those names are unique per lean type and
    /// module, and argument values in `#[graphql(args(…))]` are constants, so this
    /// means a hand-written `GraphQLFields` impl reusing a name with another value.
    pub fn add<O: Operation<Kind = K>>(&mut self, operation: O) -> Handle<O::Output> {
        let index = self.fields.len();
        let rendered = operation.render(&format!("q{index}_"));
        for declaration in rendered.declarations {
            let name = declaration
                .trim_start_matches('$')
                .split(':')
                .next()
                .unwrap_or_default()
                .to_string();
            if self.declared.insert(name) {
                self.declarations.push(declaration);
            }
        }
        for (name, value) in rendered.variables {
            if let Some(existing) = self.variables.get(&name) {
                // Only nested variables are shared, and one name has one value.
                assert!(
                    *existing == value,
                    "batch variable `${name}` is set to two different values ({existing} and {value})"
                );
                continue;
            }
            self.variables.insert(name, value);
        }
        self.fields.push(format!("q{index}: {}", rendered.field));
        Handle {
            batch: self.id,
            index,
            decode: O::decode,
            partial: O::partial,
        }
    }

    /// The number of parts added.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Whether no part was added.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Send every part in one request.
    ///
    /// A GraphQL error whose `path` starts with a part's alias belongs to that part:
    /// its [`take`](BatchResult::take) returns it, classified like the errors of a
    /// request of its own (a `FORBIDDEN` entity is that part's
    /// [`LinearError::Forbidden`]), and the other parts decode normally.
    ///
    /// Almost every root field of Linear's schema is non-null, so an error on a
    /// part's root field nulls the whole `data` (GraphQL's null propagation): then
    /// every other part's `take` is [`LinearError::MissingData`] naming the part
    /// that caused it. In a mutation batch, Linear stops at the failing mutation:
    /// the parts before it may have been applied and their results are lost, so
    /// check before retrying.
    ///
    /// Anything else fails the whole `send`: an HTTP error, an error without a
    /// part's path, a rate limit or a refused credential (retried and renewed like
    /// any request). An empty batch sends nothing.
    pub async fn send(self) -> Result<BatchResult, LinearError> {
        let parts = self.fields.len();
        let name = self.client.op_name_plain("Batch");
        let mut result = BatchResult {
            batch: self.id,
            name: name.clone(),
            status: 200,
            data: Map::new(),
            errors: vec![Vec::new(); parts],
            nulled_by: Vec::new(),
            taken: vec![false; parts],
        };
        if parts == 0 {
            return Ok(result);
        }
        let (kind, keyword) = operation_kind::<K>();
        let query = document(keyword, &name, &self.declarations, &self.fields.join(" "));
        // The envelope `{ data, errors, status }`: `execute_at` returns it (instead
        // of an error) only when every error belongs to a part. Retries happen
        // inside, so a retried batch's note ("after N attempts") never lands on a
        // part's error.
        let envelope: Envelope = self
            .client
            .execute_at(
                kind,
                Some(&name),
                &query,
                Value::Object(self.variables),
                &[],
                parts,
            )
            .await?;
        result.status = envelope.status;
        for error in envelope.errors {
            if let Some(owner) = part_of(&error, parts) {
                result.errors[owner].push(error);
            }
        }
        match envelope.data {
            Some(Value::Object(data)) => result.data = data,
            None | Some(Value::Null) => {
                result.nulled_by = (0..parts)
                    .filter(|&i| !result.errors[i].is_empty())
                    .map(|i| format!("q{i}"))
                    .collect();
            }
            Some(_) => {
                return Err(LinearError::MissingData(
                    "Response data is not an object".to_string(),
                ))
            }
        }
        Ok(result)
    }
}

/// A batch's response as `execute_at` returns it.
#[derive(serde::Deserialize)]
struct Envelope {
    data: Option<Value>,
    errors: Vec<GraphQLError>,
    status: u16,
}

/// The part an error belongs to: `path[0]` is `q<i>` with `i < parts`.
pub(crate) fn part_of(error: &GraphQLError, parts: usize) -> Option<usize> {
    let first = error.path.as_ref()?.first()?.as_str()?;
    let index: usize = first.strip_prefix('q')?.parse().ok()?;
    (index < parts && first == format!("q{index}")).then_some(index)
}

/// The typed result of one part of a [`Batch`], to [`take`](BatchResult::take)
/// from the [`BatchResult`] of that batch.
pub struct Handle<T> {
    batch: u64,
    index: usize,
    decode: fn(Value) -> Result<T, LinearError>,
    partial: fn(Value) -> Option<Value>,
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Handle<T> {}

impl<T> std::fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle")
            .field("part", &format_args!("q{}", self.index))
            .finish_non_exhaustive()
    }
}

/// The response of a [`Batch`]: each part's result, taken once through its
/// [`Handle`].
pub struct BatchResult {
    batch: u64,
    name: String,
    /// The HTTP status of the response.
    status: u16,
    data: Map<String, Value>,
    errors: Vec<Vec<GraphQLError>>,
    /// The parts whose errors nulled `data`, when they did.
    nulled_by: Vec<String>,
    taken: Vec<bool>,
}

impl std::fmt::Debug for BatchResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The data stays out, like a partial result's.
        f.debug_struct("BatchResult")
            .field("name", &self.name)
            .field("parts", &self.taken.len())
            .finish_non_exhaustive()
    }
}

impl BatchResult {
    /// The result of the part `handle` was returned for: its value, or the error
    /// of the GraphQL errors Linear reported for it, classified like a request's
    /// own ([`LinearError::GraphQL`] with the part's partial data, if any, or
    /// [`LinearError::Forbidden`], …). When another part's error nulled the whole
    /// response's `data`, it is [`LinearError::MissingData`] naming that part.
    /// Each part can be taken once; a second `take`, or a handle of another
    /// batch, is [`LinearError::Internal`].
    pub fn take<T>(&mut self, handle: Handle<T>) -> Result<T, LinearError> {
        if handle.batch != self.batch {
            return Err(LinearError::Internal(
                "batch handle used with the result of another batch".to_string(),
            ));
        }
        let alias = format!("q{}", handle.index);
        match self.taken.get_mut(handle.index) {
            Some(taken) if !*taken => *taken = true,
            Some(_) => {
                return Err(LinearError::Internal(format!(
                    "batch part '{alias}' was already taken"
                )))
            }
            None => {
                return Err(LinearError::Internal(format!(
                    "batch has no part '{alias}'"
                )))
            }
        }
        let value = self.data.remove(&alias);
        let errors = std::mem::take(&mut self.errors[handle.index]);
        if !errors.is_empty() {
            let mut err =
                crate::error::classify_errors(self.status, errors, Some(self.name.clone()));
            // A partial result, like a request's own: HTTP 2xx only.
            if let LinearError::GraphQL {
                partial,
                status: 200..=299,
                ..
            } = &mut err
            {
                *partial = value
                    .and_then(handle.partial)
                    .map(|v| Box::new(PartialData(v)));
            }
            return Err(err);
        }
        let value = value.ok_or_else(|| {
            LinearError::MissingData(if self.nulled_by.is_empty() {
                format!("No '{alias}' in response data")
            } else {
                format!(
                    "'{alias}' not returned: the response's data was nulled by an error in {}",
                    self.nulled_by.join(", ")
                )
            })
        })?;
        (handle.decode)(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_args_with_and_without_prefix() {
        assert_eq!(root_args("", &[]), (String::new(), Vec::<String>::new()));
        assert_eq!(
            root_args("", &[("id", "String!"), ("first", "Int")]),
            (
                "(id: $id, first: $first)".to_string(),
                vec!["$id: String!".to_string(), "$first: Int".to_string()]
            )
        );
        assert_eq!(
            root_args("q3_", &[("id", "String!")]),
            (
                "(id: $q3_id)".to_string(),
                vec!["$q3_id: String!".to_string()]
            )
        );
    }

    #[test]
    fn document_without_variables_has_no_parens() {
        assert_eq!(
            document("query", "Me", &[], "viewer { id }"),
            "query Me { viewer { id } }"
        );
        assert_eq!(
            document(
                "mutation",
                "M",
                &["$a: Int".into(), "$b: String".into()],
                "x(a: $a) { id }"
            ),
            "mutation M($a: Int, $b: String) { x(a: $a) { id } }"
        );
    }

    #[test]
    fn error_paths_name_parts() {
        let err = |path: Value| GraphQLError {
            message: "x".into(),
            extensions: None,
            path: serde_json::from_value(path).unwrap(),
        };
        assert_eq!(part_of(&err(serde_json::json!(["q1", "id"])), 2), Some(1));
        assert_eq!(part_of(&err(serde_json::json!(["q2"])), 2), None);
        assert_eq!(part_of(&err(serde_json::json!(["q01"])), 2), None);
        assert_eq!(part_of(&err(serde_json::json!(["issue"])), 2), None);
        assert_eq!(part_of(&err(serde_json::json!([0])), 2), None);
        assert_eq!(part_of(&err(Value::Null), 2), None);
    }
}
