# lineark-sdk

Typed, async Rust SDK for the [Linear](https://linear.app) GraphQL API.

Part of the [lineark](https://github.com/flipbit03/lineark) project — an unofficial Linear ecosystem for Rust.

## Install

```sh
cargo add lineark-sdk
```

## Quick start

```rust
use lineark_sdk::Client;
use lineark_sdk::generated::types::{User, Team};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::from_env()?;

    let me = client.whoami::<User>().await?;
    println!("Logged in as: {}", me.name.as_deref().unwrap_or("?"));

    let teams = client.teams::<Team>().first(10).send().await?;
    for team in &teams.nodes {
        println!("{}: {}",
            team.key.as_deref().unwrap_or("?"),
            team.name.as_deref().unwrap_or("?"),
        );
    }

    Ok(())
}
```

## Authentication

Create a [Linear API token](https://linear.app/settings/account/security) and provide it via any of these methods (in priority order):

| Method | Example |
|--------|---------|
| Direct | `Client::from_token("lin_api_...")` |
| Env var | `export LINEAR_API_TOKEN="lin_api_..."` then `Client::from_env()` |
| File | `Client::from_token_file(Path::new("/path/to/token"))` |
| OAuth token | `Client::from_oauth_token("lin_oauth_...")` (sent as `Authorization: Bearer …`) |

API keys are sent as is (`Authorization: lin_api_…`); OAuth access tokens as `Bearer`.

### Acting as an OAuth app (client credentials)

A service that acts as a Linear OAuth app (actor=app) authenticates with the client credentials grant. Enable **Client credentials** in the app's settings in Linear first, then:

```rust
use lineark_sdk::{Client, ClientCredentials};
use std::sync::Arc;

let auth = Arc::new(
    ClientCredentials::new(client_id, client_secret, ["read", "write", "app:mentionable", "app:assignable"])
        .or_scopes(["read", "write"]),
);
let client = Client::from_token_provider(auth.clone())?.with_max_retries(3);
// … the service runs for months; tokens renew on their own …
auth.revoke().await?; // at shutdown
```

- Tokens (30 days) renew at 90% of their lifetime, inside `credential()` (no background task); the replaced token is revoked. A token Linear refuses early is renewed and the request retried once.
- A failed renewal keeps the old token while it's still valid (and retries after 60 s); the error only surfaces when no valid token is left.
- `or_scopes` adds narrower scope sets, tried in order when Linear refuses one (HTTP 400/403). Every renewal starts again at the first set, so scopes an admin allows later are picked up, and several instances of one app ask for the same scopes (Linear replaces an app's tokens when it asks for *different* ones).
- `granted_scopes()` and `expires_at()` report the current token; `revoke()` at shutdown revokes it.
- Rotating the client secret invalidates the app's tokens at once: restart the service with the new secret.

A complete service built this way is [`examples/app_service.rs`](examples/app_service.rs); [Running in a long-running service](#running-in-a-long-running-service) walks through it.

**Keeping the token across restarts.** Without a store, every start mints a new 30-day token (and a crash-looping service piles them up). Give the provider a `TokenStore`, and a restart reuses the still-valid token:

```rust
use lineark_sdk::FileTokenStore;

let auth = Arc::new(
    ClientCredentials::new(client_id, client_secret, ["read", "write"])
        .with_store(Arc::new(FileTokenStore::new("/var/lib/my-service/linear-token.json"))),
);
```

- The token is loaded at the first `credential()` call (used when it's this app's, unexpired, and covers a configured scope set) and every new token is saved, before the one it replaces is revoked. `revoke()` clears the store.
- The file holds a live token: it's written atomically with mode `0600`, a file readable by others is refused, and it must not be committed or baked into an image. The parent directory must exist.
- Several instances may share one store: a later instance loads the running one's token; when one renews, the replaced token is revoked and each other instance pays one refused request (renewed and retried at once). Store calls time out after 10 s.
- A failing store never fails a request: the provider works as without one, and reports it with a `WARN` event (feature `tracing`). Implement `TokenStore` for a database or a secrets manager.

### Custom token providers

A client asks a `TokenProvider` for its credential before every request; `from_token` and `from_oauth_token` use a fixed one (`StaticToken`). To renew tokens (an OAuth app's token expires, or Linear revokes it early), implement the trait and pass it with `Client::from_token_provider(Arc::new(provider))`:

```rust
use lineark_sdk::{auth::BoxFuture, Credential, LinearError, TokenProvider};

// Keep the token in a `Credential`: its `Debug` hides the secret, and `{client:?}`
// prints the provider.
#[derive(Debug)]
struct MyProvider { current: std::sync::Mutex<Credential> /* + refresh logic */ }

impl TokenProvider for MyProvider {
    fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>> {
        let current = self.current.lock().unwrap().clone();
        Box::pin(async move { Ok(current) /* or fetch a new one first */ })
    }
    // Linear refused `_rejected`: mark it so the next `credential()` fetches a new one.
    fn refused(&self, _rejected: &Credential) -> bool { true }
}
```

Clones of the client share the provider, so a renewal is seen by every task. When Linear refuses a credential (`Authentication`) and `refused` returns `true`, the request is sent once more with a fresh `credential()`: mutations too (a refused request wasn't run), outside `with_max_retries`. `refused` gets the rejected credential, so a provider can ignore stale reports after it already renewed. `Forbidden` is never retried this way. File downloads from Linear's file host use the same credential and the same one retry.

## Queries

Collection queries use a builder pattern with optional pagination and filtering:

```rust
// One page; `first`/`last`/`after`/`before` page by hand
let issues = client.issues::<Issue>().first(25).send().await?;

// Search with extra filters
let results = client.search_issues::<IssueSearchResult>("bug")
    .first(10)
    .team_id("team-uuid")
    .include_comments(true)
    .send()
    .await?;
```

Every root query and mutation of Linear's schema has a generated method, named after the snake_case of its GraphQL field (`issueVcsBranchSearch` → `issue_vcs_branch_search`, `attachmentsForURL` → `attachments_for_url`). Three are renamed: `viewer` is `whoami()`, and the `projectUpdate` and `initiativeUpdate` queries are `project_update_by_id(id)` and `initiative_update_by_id(id)`, since the mutations of the same name own `project_update` and `initiative_update`. The full list, with each operation's arguments and full type, is in the [`Client` docs on docs.rs](https://docs.rs/lineark-sdk/latest/lineark_sdk/struct.Client.html). Operations Linear marks `@deprecated` carry `#[deprecated]` with Linear's reason, so the compiler warns before Linear removes one. When a schema update removes an operation, its method goes away in that release.

A query that returns a connection (`nodes` + `pageInfo`) returns `Connection<T>`; one that returns a list returns `Vec<T>`; any other returns `T` (`Option<T>` when nullable).

Every generated method returns a request value: a small struct, or a builder for an operation with optional arguments. It implements `IntoFuture`, so `client.issue::<T>(id).await` and `builder.send().await` (or just `builder.await`) send it; it can also go into a [batch](#batching) instead. Where a `Future` is required (`tokio::join!`, `futures::join!`, a `Box<dyn Future>`), call `.into_future()` or `.send()`.

Generated requests are small and their futures boxed, so they are safe to await deep in async code: a builder stores its input-object arguments (filters, inputs) in a `Box`, `.send()` and `.await` use a boxed `RequestFuture`, and `.all()` returns a `lineark_sdk::BoxFuture`. Awaiting a generated query or mutation adds only a pointer-sized future to the caller's state, so a long chain of `async fn`s doesn't overflow a thread's stack in a debug build.

Collection queries take `.first(n)`, `.last(n)`, `.after(cursor)`, `.before(cursor)` and, on most, `.include_archived(bool)`.

### Reading every page

`.send()` returns one page. Every collection builder also follows the cursors for you:

```rust
use lineark_sdk::Collected;

// Every node, at most 5,000; `truncated` is true when more existed.
let Collected { nodes, truncated } = client.issues::<Issue>()
    .filter(filter)
    .first(250)
    .all(5_000)
    .await?;

// One page at a time; stop whenever you want.
let mut pages = client.comments::<Comment>().first(100).pages();
while let Some(page) = pages.next().await {
    let page = page?;
    if page.nodes.iter().any(|c| seen.contains(&c.id)) {
        break;
    }
}
```

- **Page size** is the builder's `first`, else Linear's default (50): `all()` costs the same per request as `send()`. Linear refuses a query above 10,000 complexity points and a connection multiplies its nodes' cost by the page size, so set `.first(250)` for lean rows, and keep it lower for heavy selections.
- **`all(cap)`** returns at most `cap` nodes (`usize::MAX` for no limit; 0 sends no request). `truncated` is true when it stopped at the cap while more nodes existed. A page cut at the cap leaves no cursor to resume from; use `pages()` to resume. The first error is returned and the nodes read so far are dropped.
- **`pages()`** returns a `Pages`: `next().await` gives `Some(Ok(page))` per page, and `None` after the last page or the first error (pages already read stay yours). It isn't a `Stream`; wrap it with `futures::stream::unfold` if you need one.
- **Forward only**: paging starts at the builder's `after` (resume from a saved cursor with `.after(cursor).pages()`). With `.last(n)` or `.before(cursor)` set, `all()` and `pages()` return `LinearError::Internal` without a request; loop with `send()` to page backward.
- Each page goes through the client's retries and rate-limit handling; there is no extra throttling between pages. The futures are `Send`, so they run inside `tokio::spawn`.
- `PageInfo::next_cursor()` gives the next page's cursor (`end_cursor` when `has_next_page`) for hand-written loops.

### Lists inside an entity

Some lists only exist on a parent: an issue's history, a team's memberships, an issue's children. Every such connection gets a generated builder on `Client`, named `<field>_of_<root>`, that pages it like a root collection:

```rust
// Every history entry of ENG-1, 100 per request, at most 5,000.
let history = client
    .history_of_issue::<HistoryRow>("ENG-1")   // HistoryRow: GraphQLFields<FullType = IssueHistory>
    .first(100)
    .all(5_000)
    .await?;

// One page from a saved cursor.
let page: Connection<HistoryRow> = client
    .history_of_issue::<HistoryRow>("ENG-1").first(100).after(cursor).send().await?;
```

- The root's required arguments are the method's parameters (`id`), the connection field's arguments are setters (`first`, `after`, `order_by`, `filter`, …), and `send()`, `all(cap)` and `pages()` work as for root collections. The node type is checked against the schema (`FullType = IssueHistory`).
- Each request is `query HistoryOfIssue_HistoryRow($id: String!, $first: Int, …) { issue(id: $id) { history(first: $first, …) { nodes { … } pageInfo { … } } } }`, with only the set arguments.
- **Naming**: `<field>_of_<root>` in snake case: `history_of_issue`, `comments_of_issue`, `memberships_of_team`, `assigned_issues_of_viewer`. It never collides with a root collection (`issue_labels()` is every label, `labels_of_issue(id)` one issue's).
- **Which pairs**: every root query that returns one object, with only required arguments or none, paired with each of that object's connection fields that take `first` and `after` (108 builders today). Skipped: roots with optional arguments (`comment(id, hash)`, `projectUpdate(projectId, id)`), and deprecated roots (`attachmentIssue`, `roadmap`).
- Lists nested deeper (each cycle's issues inside `team(id).cycles`) have no builder: read them from their own root (`issues_of_cycle(id)`).

### Date filters

Date comparators (`DateComparator`, `NullableDateComparator`, `NullableTimelessDateComparator`, `NullableDurationComparator`) take typed values: `DateTimeOrDuration`, `TimelessDateOrDuration` and `IsoDuration`. A duration is relative to when the filter runs, so `-P7D` means seven days ago. Invalid values fail when they're built, not at Linear:

```rust
use lineark_sdk::generated::inputs::{DateComparator, IssueFilter};
use lineark_sdk::{DateTimeOrDuration, IsoDuration};

// Issues updated in the last 7 days.
let recent = IssueFilter {
    updated_at: DateComparator {
        gte: DateTimeOrDuration::from(IsoDuration::days(-7)).into(),
        ..Default::default()
    }
    .into(),
    ..Default::default()
};

// Issues created before a fixed time (a chrono timestamp), or parsed from a string.
let older = IssueFilter {
    created_at: DateComparator {
        lt: DateTimeOrDuration::from(chrono::Utc::now() - chrono::TimeDelta::hours(1)).into(),
        gte: "2026-01-01".parse::<DateTimeOrDuration>()?.into(),
        ..Default::default()
    }
    .into(),
    ..Default::default()
};
let issues = client.issues::<Issue>().filter(recent).first(50).send().await?;
```

### Operation names

Every generated operation carries a name, sent as `operationName` and shown in errors (`GraphQL errors in Issues_MentionRow: …`). Generated operations are named `<RootField>_<SelectionType>` (e.g. `Issues_MentionRow`, `IssueCreate_IssueRef`), so logs, traces and gateways tell call sites apart; mutations that return their payload type (no selection type) use the bare root name (`CommentDelete`). The default comes from `std::any::type_name` and is for humans, not for matching. For a stable name, set one per call site:

```rust
let rows = client.with_operation_name("PollMentions").issues::<MentionRow>().first(50).send().await?;
```

A hand-written document passed to `execute` keeps its own name (anonymous documents send no `operationName`).

## Custom field selection

All queries are generic over `T: DeserializeOwned + GraphQLFields`. By default they use the generated types (which fetch all scalar fields), but you can define custom lean structs to fetch only the fields you need.

The derive macro is re-exported by `lineark-sdk` — **you don't need to add `lineark-derive` to your `Cargo.toml`**. Just import and use:

```rust
use lineark_sdk::GraphQLFields; // gives you both the trait AND #[derive(GraphQLFields)]
```

The generated code names the trait by its full path (`::lineark_sdk::GraphQLFields`), so `#[derive(lineark_sdk::GraphQLFields)]` works without importing it; a crate that renames the `lineark-sdk` dependency must keep the name `lineark_sdk`.

Custom types **must** include `#[graphql(full_type = X)]` pointing to the corresponding generated type — this is required for the type to satisfy the query's `FullType` constraint, and it also validates your fields at compile time (misspelled or nonexistent fields are a compile error):

```rust
use lineark_sdk::{Client, GraphQLFields};
use lineark_sdk::generated::types::Issue;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct LeanIssue {
    id: Option<String>,
    title: Option<String>,
}

let client = Client::from_env()?;
let issues = client.issues::<LeanIssue>().first(10).send().await?;
for issue in &issues.nodes {
    println!("{}", issue.title.as_deref().unwrap_or("?"));
}
```

The `#[derive(GraphQLFields)]` macro generates a `selection()` method from the struct's field names, so the query fetches exactly those fields — no overfetching. For nested objects, annotate with `#[graphql(nested)]` (each nested type also needs its own `#[graphql(full_type = X)]`):

```rust
use lineark_sdk::generated::types::Team;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct IssueWithTeam {
    id: Option<String>,
    title: Option<String>,
    #[graphql(nested)]
    team: Option<LeanTeam>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Team)]
#[serde(rename_all = "camelCase")]
struct LeanTeam {
    id: Option<String>,
    key: Option<String>,
}
```

A nested list is a `Connection<T>` of your lean node type. It selects `nodes { … }` and `pageInfo { hasNextPage endCursor hasPreviousPage startCursor }`, so you can tell when Linear cut the list at its page size:

```rust
use lineark_sdk::Connection;
use lineark_sdk::generated::types::IssueLabel;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueWithLabels {
    id: Option<String>,
    #[graphql(nested)]
    labels: Connection<LabelRow>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    name: Option<String>,
}

let issue = client.issue::<IssueWithLabels>(id).await?;
if issue.labels.page_info.has_next_page { /* more labels than this page */ }
```

`Connection<LabelRow>`'s full type is the schema's connection type for `LabelRow`'s full type: `IssueLabelConnection`, which is what the parent field `Issue.labels` holds. Codegen links each node type to its connection (the `ConnectionOf` trait), so there's no wrapper struct to write.

Nested fields are checked against the field's schema type: the nested struct's `full_type` must be the type of that field. `Option` and `Vec` around it are matched like on scalar fields (a lean `T` or `Option<T>` for a schema `Option<T>`), and `Box` is ignored: box a nested field or not, whatever the generated type does (codegen boxes only to break type cycles). Write the wrappers out (`Option<Vec<LabelRow>>`, or through a `macro_rules!` type): a type alias like `type Rows = Vec<LabelRow>;` isn't seen through and is taken for the nested struct. A struct reused for a field of another type is a compile error, even when its field names happen to exist on both:

```rust
#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nested)]
    team: Option<LeanUser>, // LeanUser has `full_type = User`, but Issue.team is a Team
}
```

```text
error[E0277]: field type `Option<User>` does not match the schema type `Option<Box<Team>>`
   = note: if this is a `#[graphql(nested)]` field, the nested struct's `full_type` must be the schema type of this field
```

The same goes for `Connection<Row>` (`labels: Connection<IssueRow>` on `Issue` is refused: `Issue.labels` is an `IssueLabelConnection`, not an `IssueConnection`) and for fields in `on = X` fragments, checked against `X`'s field.

`#[graphql(…)]` keys are strict: a struct takes only `full_type = …`, a field takes `nested`, `args(…)`, `on = …`, `typename` and `field = "…"`. Anything else (`#[graphql(nestd)]`), a repeated key or a malformed value is a compile error at the offending tokens.

Root connection queries (`client.issues::<T>()…send()`) select the same four `pageInfo` fields, so `has_previous_page` and `start_cursor` are filled and `.last()`/`.before()` paging works backward.

### Arguments on nested fields

A nested list returns Linear's default page of 50. To ask for more (or filter, or order), put the field's arguments in `args(…)`:

```rust
use lineark_sdk::generated::enums::PaginationOrderBy;
use lineark_sdk::generated::types::Comment;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct ReadIssue {
    identifier: Option<String>,
    #[graphql(nested, args(first = 250))]
    labels: Connection<LabelRow>,
    #[graphql(nested, args(first = 100, order_by = PaginationOrderBy::CreatedAt))]
    comments: Connection<CommentRow>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
struct CommentRow {
    body: Option<String>,
}

let issue = client.issue::<ReadIssue>(id).await?;
```

The arguments are checked at compile time against the schema: each field with arguments has a generated args struct (`generated::args::IssueLabelsArgs` for `Issue.labels`), and each `name = value` sets one of its fields with `Into`, so `first = 250` fills an `Option<i64>` and `after = "abc"` an `Option<String>`. A mistake is a compile error:

- an unknown argument: ``no field `firstt` on type `IssueChildrenArgs` `` (with rustc's "did you mean");
- a value of the wrong type: ``the trait `From<&str>` is not implemented for `i64` ``;
- `args` on a field that takes none: ``no associated function or constant named `__args_identifier` found for struct `Issue` ``;
- `args` without `#[graphql(full_type = …)]` on the struct.

`args(…)` works on scalar fields too (`#[graphql(args(include_archived = true))] issue_count: Option<i64>` on a `Team`). The values are sent as GraphQL variables (`labels(first: $labels_69eec81a_first)`), declared in the header of whatever query or mutation selects the type, at any depth. Variable names include a hash of the lean type, the field and the `args(…)` tokens, so the same lean type used twice in one request declares its variables once, and two lean types with different arguments on one field don't clash.

Argument values must be constant expressions (literals, enum variants, a `fn` that always returns the same filter): the derive evaluates them each time it builds the selection. Required arguments (`Team.membership(userId!)`) aren't checked at compile time; leaving one out is a Linear error. To select one field twice with different arguments, use aliases (below).

`GraphQLFields` has an `arguments()` method (default: none) that lists these variables. A hand-written `GraphQLFields` impl whose `selection()` embeds another type's selection must forward that type's `arguments()` too, or the request uses undeclared variables and Linear refuses it:

```rust
impl<T> GraphQLFields for MyWrapper<T>
where
    Connection<T>: GraphQLFields,
{
    type FullType = <Connection<T> as GraphQLFields>::FullType;
    fn selection() -> String {
        <Connection<T> as GraphQLFields>::selection()
    }
    fn arguments() -> Vec<lineark_sdk::Argument> {
        <Connection<T> as GraphQLFields>::arguments()
    }
}
```

For a hand-written GraphQL document, use `Client::execute`. If it embeds a lean type's `selection()`, add that type's variables with `lineark_sdk::field_selection::declare(T::arguments(), &mut variables)`, which returns the `$name: Type` declarations for your header.

### Aliases

A struct field selects the schema field of the same name. `#[graphql(field = "<schemaName>")]` names another schema field: the struct field's name in camelCase becomes a GraphQL alias for it. That selects one field twice in one request, e.g. an issue's open and completed sub-issues:

```rust
use lineark_sdk::generated::inputs::IssueFilter;

fn open_filter() -> IssueFilter {
    lineark_sdk::strict::from_value(serde_json::json!({
        "state": { "type": { "nin": ["completed", "canceled"] } }
    })).unwrap()
}
fn done_filter() -> IssueFilter {
    lineark_sdk::strict::from_value(serde_json::json!({
        "state": { "type": { "eq": "completed" } }
    })).unwrap()
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct IssueChildren {
    #[graphql(field = "children", nested, args(filter = open_filter()))]
    open_children: Connection<ChildRow>,
    #[graphql(field = "children", nested, args(filter = done_filter()))]
    done_children: Connection<ChildRow>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct ChildRow {
    identifier: Option<String>,
}
```

This selects `openChildren: children(filter: $openChildren_<hash>_filter) { … } doneChildren: children(filter: $doneChildren_<hash>_filter) { … }`, and both lists deserialize into their fields. It also renames a field, for instance one named after a Rust keyword: `#[graphql(field = "type")] kind: Option<String>` selects `kind: type`. When `field` equals the camelCase name, nothing changes (`#[graphql(field = "title")] title` selects `title`).

- `field` is the schema field's exact name, as the schema writes it, in a string. The checks use it: `field = "childrn"` or `field = "assigned_issues"` (for `assignedIssues`) is ``no associated function or constant named `__field_childrn` `` (codegen gives every object and interface type a hidden `__field_<name>` marker per field), and `args(…)` are checked against that field's arguments.
- The response key is the struct field's name as serde's `rename_all = "camelCase"` writes it: each `_` dropped and the letter after it uppercased (`open_children` → `openChildren`), so serde reads it with that attribute. Without `field`, the key is also the schema field and must be its exact name: `subscribed_to_dpa` selects `subscribedToDpa`, so the schema's `subscribedToDPA` needs `#[graphql(field = "subscribedToDPA")]`. A field-level `#[serde(rename = "…")]` other than the key is a compile error, since serde would read another key than the selection asks for.
- Response keys are unique in a struct, `on = X` fields and a `typename` field (`__typename`) included: two fields with one key (`foo_bar` and `fooBar`) are a compile error at the second.
- Variables are named after the response key (`openChildren_<hash>_filter`), so two aliases of one field get their own.
- Keys aren't compared across the variants of a derived enum (below). Linear refuses `... on A { x: foo } ... on B { x: bar }` when the two fields differ in type, so give such fields different names.

### Generic and wrapper types

A lean type can be generic, so one shape serves several rows. A service that reads "an issue with its comments" in several places, each with its own comment row, writes it once:

```rust
use lineark_sdk::generated::types::{Comment, Issue};

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueWith<C: GraphQLFields<FullType = Comment>> {
    identifier: Option<String>,
    #[graphql(nested, args(first = 100))]
    comments: Connection<C>,
}

let issue = client.issue::<IssueWith<CommentRow>>("ENG-1".into()).await?;
```

`IssueWith<CommentRow>` selects and is checked like the same struct written with `Connection<CommentRow>`.

- **A type parameter used in a nested field pins its schema type**: `C: GraphQLFields<FullType = Comment>`, inline or in a `where` clause. The derive checks a nested field by comparing its schema type with the leaf's full type; with the pin, `Connection<C>`'s full type is known to be `CommentConnection` in generic code, so the check stays as strict as for a concrete row (`FullType = User` is ``field type `UserConnection` does not match the schema type `Option<CommentConnection>` ``). Without a pin it's a compile error at the parameter, with or without `full_type` (`Connection<C>` itself needs `C`'s full type to find its connection type): ``type parameter `C` is used in nested field `comments`; pin its schema type``. The derive can't infer the pin: it doesn't know which schema type `C` stands for.
- **A plain (not nested) field can't have a type parameter as its type** (`value: Option<T>`): its check needs the schema field to be `FieldCompatible` with every `T`, so it fails to compile (``the trait `FieldCompatible<Option<T>>` is not implemented``). Make such a field a concrete type, or nest a lean type.
- **`full_type` can't mention a type parameter** (`full_type = F` is a compile error): the checks read the full type's fields. A wrapper whose full type is its field's uses `transparent` (below).
- Lifetimes and const parameters pass through, and a `where` clause may name `Self`. Each instantiation names its own variables, so `IssueWith<RowA>` and `IssueWith<RowB>` can share one request, and so can `Page<3>` and `Page<5>` with `args(first = N)`.
- **Serde.** Holding a plain `Connection<C>` needs no `#[serde(bound)]`. A struct-level `#[serde(default)]` does: serde then needs `IssueWith<C>: Default`, and a derived `Default` asks for `C: Default`. Prefer `#[serde(default)]` on the fields that need it.
- A derived enum (below) follows the same rule: `enum InboxOf<I: GraphQLFields<FullType = IssueNotification>> { IssueNotification(I), … }`. A variant holding the bare parameter has its serde tag checked against the pinned type as usual. The checks that need the concrete lean type (that `I` doesn't read `__typename`, or the tag of a variant like `V(Wrapper<I>)`) run when the enum's selection is instantiated with it: a compile error in `cargo build` or `cargo test`, not reported by `cargo check`.

`#[graphql(transparent)]` derives a wrapper around one other lean type: its full type, selection and arguments are that field's type's. For a connection printed as its node array:

```rust
#[derive(Deserialize, GraphQLFields)]
#[graphql(transparent)]
struct Nodes<T>(Connection<T>);
```

The struct has exactly one field (tuple or named), no `full_type` and no field attributes; it does no checks of its own, since the field type's impl did them. A named field also needs `#[serde(transparent)]`, so serde reads the JSON the selection asks for (a tuple struct with one field already reads its field's JSON).

## Interfaces and unions

Linear's schema has interfaces (`Notification`, `NotificationSubscription`, `Entity`, `Node`, `ArchivePayload`) and unions (`AgentActivityContent`, `ExternalEntityInfoMetadata`, `OrganizationInviteDetailsPayload`). A notification, for example, is one of 15 concrete types (`IssueNotification`, `ProjectNotification`, …) behind the `Notification` interface.

A lean type for an interface selects the interface's own fields as usual, and the fields of one concrete type with `#[graphql(on = X)]`; `#[graphql(typename)]` selects `__typename`, the concrete type's name:

```rust
use lineark_sdk::generated::types::{Comment, Issue, IssueNotification, Notification};

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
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

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Comment)]
struct CommentRow {
    body: Option<String>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    identifier: Option<String>,
}

let page = client.notifications::<MentionRow>().first(50).send().await?;
for n in &page.nodes {
    if n.kind == "IssueNotification" { /* n.comment, n.issue */ }
}
```

This selects `__typename id ... on IssueNotification { comment { body } issue { identifier } }`. Fields with the same `on` type share one inline fragment, in the order they first appear. The checks are compile-time:

- `X` must be a possible type of the struct's `full_type` (it implements the interface, or is a member of the union), else ``error[E0277]: `…::Team` is not a possible type of `Notification` ``. The generated `PossibleType<A>` trait (`impl PossibleType<Notification> for IssueNotification`) is that link, and it carries the name written after `... on`, so `use IssueNotification as IN; on = IN` still sends `IssueNotification`.
- An `on` field is checked against `X`'s fields, as other fields are against the full type; `on` combines with `nested` and `args(…)` (the arguments are `X`'s field's).
- An `on` field must be `Option<_>` or have `#[serde(default)]` (on the field or the struct): it's absent from the JSON of every other type, so a required field would fail on the first notification of another type.
- A `typename` field must also carry `#[serde(rename = "__typename")]` (or `rename(deserialize = "__typename")`), since the derive and serde name fields independently.
- `on` needs `#[graphql(full_type = …)]`.
- One `on` per field (a repeated `on`, `nested`, `typename` or `args` is a compile error); for the same field on several possible types, use one field per type.
- A field named `typename`, or one read from `__typename`, needs `#[graphql(typename)]`; without it the selection would ask for `typename`, which Linear rejects.

The generated types work as full types too. An interface is a struct with the interface's fields plus `typename: Option<String>` (`__typename`); its full selection is `__typename` and its scalar fields, so `client.notifications::<Notification>()` deserializes any notification. A union is an enum tagged by `__typename`, one variant per member and `Unknown` for members Linear adds later:

```rust
use lineark_sdk::generated::types::AgentActivityContent;

match activity.content {
    Some(AgentActivityContent::AgentActivityResponseContent(r)) => println!("{:?}", r.body),
    Some(AgentActivityContent::Unknown) => { /* a newer kind of content */ }
    _ => {}
}
```

A union's full selection is `__typename ... on M { <M's scalar fields> }` for each member. Serializing `Unknown` gives `{"__typename":"Unknown"}`: the member's real name isn't kept. And `strict::from_value` can't see unknown keys inside a union variant (serde buffers an internally tagged enum's content before picking the variant), so strict deserialization of a union checks only the tag.

### One variant per concrete type

When the code handles each concrete type differently (the usual case for a union, or for a service that reacts to notifications by kind), derive `GraphQLFields` on an enum instead. Each variant holds the lean type of one concrete type, and serde picks the variant by `__typename`:

```rust
use lineark_sdk::generated::types::{IssueNotification, Notification, ProjectNotification};

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox {
    IssueNotification(IssueNotifRow),
    #[serde(rename = "ProjectNotification")]
    Project(ProjectNotifRow),
    #[serde(other)]
    Other,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = IssueNotification)]
struct IssueNotifRow {
    id: String,
    #[graphql(nested)]
    issue: Option<IssueRow>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectNotification)]
#[serde(rename_all = "camelCase")]
struct ProjectNotifRow {
    id: String,
    project_id: Option<String>,
}

let page = client.notifications::<Inbox>().first(50).send().await?;
for n in &page.nodes {
    match n {
        Inbox::IssueNotification(n) => { /* n.issue */ }
        Inbox::Project(n) => { /* n.project_id */ }
        Inbox::Other => { /* a type the enum doesn't list */ }
    }
}
```

This selects `__typename ... on IssueNotification { id issue { identifier } } ... on ProjectNotification { id projectId }`, and forwards the variants' nested arguments. The rules, all checked at compile time:

- The enum has `#[graphql(full_type = …)]` (an interface or union, and its only `graphql` key) and `#[serde(tag = "__typename")]`; without the tag serde expects externally tagged JSON and every response would fail.
- A variant is either a one-field tuple variant holding a lean type, or the one unit variant marked `#[serde(other)]`. Struct variants, several fields, and other unit variants are refused.
- A variant's concrete type is its lean type's `full_type`, which must be a possible type of the enum's `full_type` (the same `PossibleType` error as `on`).
- A variant's serde tag must equal that type's GraphQL name: name the variant after the type, or add `#[serde(rename = "<TypeName>")]` (or `rename(deserialize = …)`). Otherwise every node of that type would land in `Other` at runtime. An enum-level `rename_all` other than `PascalCase` is refused, since it would change the tags.
- A variant's lean type can't read `__typename` (no `#[graphql(typename)]` field): the enum's tag consumes it. The variant tells you the type.
- A variant's lean type must have a concrete object type as its `full_type` (`IssueNotification`, not the `Notification` interface): `__typename` always names the concrete type, so a variant for an interface would never match.
- A variant whose lean type selects nothing gets no fragment; it's still chosen by `__typename`.
- `Other` can't carry data: serde's `#[serde(other)]` must be a unit variant. To keep the common fields of every type (`id`, `createdAt`, …) whatever the type, use the struct form above, where fields without `on` are the interface's own.

As with a generated union, `strict::from_value` can't see unknown keys inside a variant's payload (serde buffers an internally tagged enum's content), so strict deserialization of a derived enum checks only the tag.

## Mutations

Mutations follow the same rule as queries. A mutation whose arguments are all required takes them all and is awaited directly; one with optional arguments returns a builder: required arguments in the call, optional ones as setters, then `.send()` (or `.await`). Mutations whose payload has an entity are generic over its selection — use turbofish or let the type be inferred:

```rust
use lineark_sdk::generated::inputs::IssueCreateInput;
use lineark_sdk::generated::types::Issue;

// All arguments required: a direct call.
let issue = client.issue_create::<Issue>(IssueCreateInput {
    team_id: "team-uuid".to_string(),              // required
    title: "Fix the bug".to_string().into(),       // nullable → MaybeUndefined
    priority: 2.into(),                            // nullable → MaybeUndefined
    ..Default::default()
}).await?;

// Optional arguments: a builder. An unset optional argument isn't sent.
let deleted = client
    .issue_delete::<Issue>("issue-uuid")
    .permanently_delete(true)
    .send()
    .await?;
```

A mutation whose payload has no entity returns its generated payload type: deletes return `DeletePayload`, so read `.success` and `.entity_id` (`success: false` is `LinearError::MutationFailed`, never an `Ok`):

```rust
let payload = client.comment_delete("comment-uuid".to_string()).await?;
println!("deleted {:?}", payload.entity_id);
```

Scalar arguments use the same Rust types as everywhere else: a `DateTime` argument is a `chrono::DateTime<Utc>` (`issue_relation_create(input).override_created_at(at)`), `JSON` stays `serde_json::Value`.

**Migrating from v6.** Generated methods return request values that implement `IntoFuture` instead of being `async fn`s: `client.issue::<T>(id).await` is unchanged, and where a `Future` is required (`tokio::join!`, `futures::join!`, `Box<dyn Future>`), call `.into_future()` or `.send()`. Mutations with optional arguments return a builder: `client.issue_delete::<T>(Some(true), id).await` becomes `client.issue_delete::<T>(id).permanently_delete(true).send().await` (`comment_update`, `comment_resolve`, `project_create`, `document_delete`, `file_upload`, `issue_label_create`, `issue_label_update`, `issue_relation_create`, `issue_archive`, `issue_delete`, `team_membership_delete`, `team_create`, `team_update`). Mutations without an entity return their typed payload instead of `serde_json::Value` (`comment_delete`, `issue_label_delete`, `issue_relation_delete`, `project_milestone_delete`, `team_delete`, `team_membership_delete`, `image_upload_from_url`); `file_upload` is generic over the `UploadFile` selection. `issue_relation_create`'s `override_created_at` is `chrono::DateTime<Utc>` instead of `serde_json::Value`. Date filter comparators take `DateTimeOrDuration` / `TimelessDateOrDuration` / `IsoDuration` instead of `serde_json::Value`: `gte: json!("-P7D").into()` becomes `gte: DateTimeOrDuration::from(IsoDuration::days(-7)).into()` (or `"-P7D".parse::<DateTimeOrDuration>()?.into()`); filters deserialized from JSON keep working.

### Inputs from untrusted JSON

Inputs deserialize leniently, as serde does by default: a key the type doesn't know is dropped. For JSON you don't control (config files, saved filters, an LLM's tool call), that hides typos: `{"tema": {...}}` becomes an empty `IssueFilter`, which matches every issue, and `{"assigneId": "..."}` becomes an update that succeeds and changes nothing. `lineark_sdk::strict::from_value` / `from_str` deserialize any type and make every unknown key, at any depth, an error that names its path:

```rust
use lineark_sdk::generated::inputs::IssueFilter;
use lineark_sdk::strict::{self, StrictError};

let json = serde_json::json!({ "team": { "id": { "eqq": "team-uuid" } } });
match strict::from_value::<IssueFilter>(json) {
    Ok(filter) => { /* use it */ }
    Err(StrictError::UnknownFields(keys)) => eprintln!("unknown: {keys:?}"), // ["team.id.eqq"]
    Err(StrictError::Invalid(e)) => eprintln!("invalid: {e}"),               // wrong type, missing field, ... (an unknown enum value parses as `Unknown`)
}
```

The default (`serde_json::from_value`) doesn't change.

### Three-state fields on update/create inputs

Nullable input fields use [`MaybeUndefined<T>`](crate::MaybeUndefined) so you
can distinguish "leave unchanged" from "explicit null" — GraphQL's nullable
inputs carry both meanings, and `Option<T>` + `skip_serializing_if` can only
express the first.

| Intent | Value | Wire form |
|---|---|---|
| Leave unchanged | `MaybeUndefined::Undefined` (the default) | field omitted |
| Clear on the server | `MaybeUndefined::Null` | `"field": null` |
| Set to a value | `MaybeUndefined::Value(v)` or `v.into()` | `"field": v` |

```rust
use lineark_sdk::generated::inputs::ProjectUpdateInput;
use lineark_sdk::MaybeUndefined;

// Rename a project AND clear its lead in a single mutation.
let input = ProjectUpdateInput {
    name: "New name".to_string().into(),
    lead_id: MaybeUndefined::Null,
    ..Default::default()
};
client.project_update::<Project>(input, project_id).await?;
```

Required fields (schema type ends with `!`) stay as plain `T` — no wrapper.

## Batching

Linear meters requests and query complexity as two separate hourly budgets ([rate limiting](https://linear.app/developers/rate-limiting)). A service that polls several unrelated things per cycle (the viewer, its inbox, a few issues) spends one request each and runs out of requests long before complexity. A batch sends several generated operations in one request, each with its usual type:

```rust
let mut batch = client.query_batch();
let me = batch.add(client.whoami::<Me>());
let inbox = batch.add(client.notifications::<MentionRow>().first(50));
let issue = batch.add(client.issue::<IssueRow>("ENG-1".to_string()));
let mut out = batch.send().await?;          // one HTTP request
let me: Me = out.take(me)?;
let inbox: Connection<MentionRow> = out.take(inbox)?;
let issue: IssueRow = out.take(issue)?;
```

`add` takes the request value (don't `.await` it) and returns a typed handle; `take` returns that part's result, once. Part `i` is aliased `q{i}` and its root variables are renamed `$q{i}_<name>`; the same root field twice (two `issue` parts) is fine. The batch is named `Batch` (or by `with_operation_name`) and sent with the client it came from.

- **Errors per part.** A GraphQL error whose `path` starts with a part's alias is that part's: its `take` returns it, classified as for a request of its own (`LinearError::GraphQL` with the part's partial data, if any; an entity the caller can't access is that part's `LinearError::Forbidden`), and the other parts decode normally. A mutation part checks `success` like the mutation sent alone. An error without a part's path, an HTTP error (401, 403, 429, 5xx), a rate limit or a refused credential fails `send()` as a whole.
- **One failing root fails the others' data.** Almost every root field in Linear's schema is non-null, so when a part's root field fails (an unknown id, an entity you can't access), GraphQL nulls the whole `data`: the failing part's `take` returns its error, and every other part's `take` returns `LinearError::MissingData` ("'q0' not returned: the response's data was nulled by an error in q1"). Only an error inside a part (a nested field) leaves the others' data. Send reads that may fail (a lookup by an id that may be gone) on their own, or retry the other parts.
- **Mutations stop at the first failure.** In a mutation batch, Linear runs the parts in order and stops at a failing one; the parts before it may have been applied, and when the error nulls `data` their results are lost. Check before retrying.
- **One complexity limit.** Linear's cap (10,000 points per request) applies to the whole document, the sum of its parts.
- **No paging inside a batch.** A connection part is one page; `all()` and `pages()` need one request per page, so they aren't available on a part.
- **Mutations.** `client.mutation_batch()` holds mutations only (adding a mutation to a query batch, or a query to a mutation batch, doesn't compile). Linear runs its parts in the order they were added, and a mutation batch is never resent after a timeout or 5xx, like a single mutation; a query batch is retried like a query.

## For apps

A service that acts as a Linear app (it polls, reacts to mentions, links its work to issues, posts status) uses the same generated methods as everything else. Lean types keep each request small:

```rust
use lineark_sdk::generated::enums::ProjectUpdateHealthType;
use lineark_sdk::generated::inputs::*;
use lineark_sdk::generated::types::*;
use lineark_sdk::GraphQLFields;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Notification)]
struct InboxItem {
    id: String,
    #[graphql(field = "type")]
    kind: String,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Reaction)]
struct ReactionRef { id: String }

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Attachment)]
struct AttachmentRef { id: String, url: String }

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = ProjectUpdate)]
struct UpdateRef { id: String, url: String }

// Inbox: read it, mark an item read, archive it.
let inbox = client.notifications::<InboxItem>().first(50).send().await?;
for item in &inbox.nodes {
    let read = NotificationUpdateInput { read_at: chrono::Utc::now().into(), ..Default::default() };
    client.notification_update::<InboxItem>(read, item.id.clone()).await?;
    client.notification_archive::<InboxItem>(item.id.clone()).await?;
}

// Acknowledge a mention with a reaction (`reaction_delete(id)` takes it back).
let reaction = client
    .reaction_create::<ReactionRef>(ReactionCreateInput {
        emoji: "eyes".to_string(),
        comment_id: comment_id.clone().into(),
        ..Default::default()
    })
    .await?;

// Link a PR to an issue; `attachments_for_url(url)` finds what's already linked.
// (`attachment_create(input)` creates or updates the attachment with the same
// URL on the same issue, for links your app manages itself.)
let link = client
    .attachment_link_url::<AttachmentRef>("https://github.com/acme/app/pull/42", "ENG-123")
    .title("PR #42")
    .send()
    .await?;
let linked = client.attachments_for_url::<AttachmentRef>(link.url.clone()).send().await?;

// Post a project status update.
let update = client
    .project_update_create::<UpdateRef>(ProjectUpdateCreateInput {
        project_id: project_id.clone(),
        body: "Shipped the importer.".to_string().into(),
        health: ProjectUpdateHealthType::OnTrack.into(),
        ..Default::default()
    })
    .await?;

// Agent sessions: report progress in a session Linear started for the app.
#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = AgentActivity)]
struct ActivityRef { id: String }

client
    .agent_activity_create::<ActivityRef>(AgentActivityCreateInput {
        agent_session_id: session_id.clone(),
        content: serde_json::json!({ "type": "thought", "body": "Reading the issue…" }),
        ..Default::default()
    })
    .await?;
```

`agent_sessions()`, `agent_session(id)`, `agent_activities()`, `agent_session_update(input, id)`, `agent_session_create_on_issue(input)` and `agent_session_create_on_comment(input)` cover the rest of the agent API; `user(id)` and `organization()` resolve a user or the workspace.

## Running in a long-running service

[`examples/app_service.rs`](examples/app_service.rs) is a small, complete service that acts as a Linear OAuth app (actor=app): it polls the app's mentions, pages each mentioned issue's history, replies once per mention and marks the mention read, until Ctrl-C or SIGTERM.

```sh
export LINEAR_CLIENT_ID=… LINEAR_CLIENT_SECRET=…
cargo run -p lineark-sdk --features tracing --example app_service -- --once   # one round
cargo run -p lineark-sdk --features tracing --example app_service -- --help
```

The choices it makes, in order, and why:

1. **Client credentials** ([details](#acting-as-an-oauth-app-client-credentials)). The app authenticates as itself, with no user's token, and tokens renew on their own inside `credential()`. Each renewal revokes the token it replaces, so a long-running service never leaves a trail of live 30-day tokens.
2. **`or_scopes`**. It asks for `read`, `write` and `app:mentionable`, and falls back to `read` and `write` when the workspace refuses the wider set; `granted_scopes()` at startup says which one it got (a warning when it lacks `app:mentionable`). A `whoami` call at startup makes a wrong secret or a disabled grant fail at once, not at the first mention.
3. **Retries** ([details](#timeouts-and-retries)). `with_max_retries(3)` retries connect errors, rate limits that lift within 60 s, and (for queries only) timeouts and HTTP 502/503/504. A mutation is never resent after a timeout or 5xx, since the write may already have been applied: the next point makes the service's own second attempt safe.
4. **Idempotent creates** ([details](#error-handling)). The reply comment's `id` is chosen by the client and derived from the notification id (a name-based UUID v5, stamped as version 4 since Linear documents ids "in UUID v4 format"). A second attempt, in the next round or after a restart, sends the same id, and Linear refuses it with a conflict. `is_conflict()` matches Linear's message text, and Linear also sends phantom "conflict on insert" errors, so on a conflict the service reads the comment back by that id: only when it exists does the reply count as already posted; otherwise the attempt failed and the mention stays unread.
5. **Polling without gaps** ([reading every page](#reading-every-page)). Each round reads the mentions created since the previous round started, minus a margin (the poll interval, at least 2 minutes) for clock skew and indexing lag, and follows every page (`all(usize::MAX)`), so a burst isn't cut off. At start it looks back 24 hours, so mentions that arrived while it was down are answered. Mentions already marked read are skipped, and the fixed reply id makes one seen twice harmless. The window moves on after every round whose poll succeeded: a mention that fails is kept in memory and retried in the next rounds, and after three failed attempts it's logged and left unread (the next restart's look-back tries it again), so one bad mention can't hold up the others.
6. **Rate-limit info** ([details](#rate-limits)). Each round logs `last_rate_limit()`, and the service sleeps until a budget (requests, complexity, or the operation's own) resets when less than 5% of it is left. A `RateLimited` error that retries didn't absorb stops the round at once (the rest of the mentions wait) and the service sleeps until `retry_at()`, at least one interval.
7. **Interfaces and paging** ([interfaces](#interfaces-and-unions), [nested arguments](#arguments-on-nested-fields), [paging inside an entity](#lists-inside-an-entity)). Mentions come from `notifications`, filtered on `type` `issueCommentMention` and `createdAt` (a `NotificationFilter` built with [`strict::from_value`](#inputs-from-untrusted-json), so a misspelled key fails instead of widening the filter), and read through `#[graphql(on = IssueNotification)]` for the comment and the issue (with `labels` under `args(…)`). The issue's history is paged with `history_of_issue(id).all(cap)`. A handled mention is marked read with `notificationUpdate(id, { readAt })`, which changes that one notification (`inboxNotificationUpdate` changes a whole group of the grouped inbox).
8. **Operation names** ([details](#operation-names)). The poll runs under `with_operation_name("PollMentions")`, a stable name in Linear's logs and in traces.
9. **`tracing`** ([details](#tracing)). With the feature on, each operation's span (name, attempts, complexity, remaining budgets) goes to stderr through `tracing-subscriber`.
10. **Keeping the token** ([details](#acting-as-an-oauth-app-client-credentials)). A `FileTokenStore` (`--token-file`) keeps the token across restarts, so a restart (or a crash loop) reuses it instead of minting a new one. On Ctrl-C, or SIGTERM on Unix (what service managers send), the service finishes the round and exits, keeping the token. Only a permanent shutdown revokes it: `--revoke-on-exit` calls `revoke()`, which also clears the store.

The example takes its arguments by hand (no CLI framework) and builds only with the `tracing` feature; `--once` runs one round and exits non-zero if anything in it failed. CI compiles and lints it; it isn't run against Linear, since a test can't make a person mention the app.

## File upload and download

The SDK provides high-level helpers for Linear's file operations:

```rust
// Upload a file (two-step: get signed URL from Linear, then PUT to GCS)
let bytes = std::fs::read("screenshot.png")?;
let result = client.upload_file("screenshot.png", "image/png", bytes, false).await?;
println!("Asset URL: {}", result.asset_url);

// Download a file from Linear's CDN
let result = client.download_url("https://uploads.linear.app/...").await?;
std::fs::write("output.png", &result.bytes)?;
```

- **Size cap.** Downloads are refused over 100 MiB with `LinearError::DownloadTooLarge`. Raise it for the client with `Client::with_max_download_size(bytes)`, or per call with `.max_size(n)`.
- **The download builder.** `client.download(url)` configures a download: `.linear_only()` refuses anything but Linear's file host (`LinearError::DownloadRefused`, no request sent), `.max_size(n)` overrides the cap, then `.bytes()` reads it into memory or `.to_writer(&mut w)` streams it into any `tokio::io::AsyncWrite`. `download_url(url)` is the shorthand for `download(url).bytes()`. A service that downloads files linked in issue text (which anyone in the workspace can write) should use `linear_only()`:

  ```rust
  let mut file = tokio::fs::File::create("attachment.bin").await?;
  client.download(&url_from_issue_text).linear_only().to_writer(&mut file).await?;
  ```
- **Signed file URLs.** `client.clone().with_signed_file_urls(Duration::from_secs(600))` asks Linear to sign every file URL in that client's responses: they work without a token until they expire, so another system (a browser, a chat message, a model reading images) can fetch them. A signed URL is a bearer credential while it lives; Linear may cap its lifetime.
- **The token goes only to `https://uploads.linear.app`** (the configured uploads origin, matched by scheme, host and port); every other URL, including other `*.linear.app` hosts and plain `http`, is fetched without it. Redirects to another host drop it too.
- **Untrusted URLs:** `download_url` fetches any URL it is given. For URLs taken from user content, use `download(url).linear_only()` (server-side request forgery).
- Errors from file transfers don't contain signed URLs (query strings are stripped), and their bodies are cut at 4 KiB.

## Error handling

All methods return `Result<T, LinearError>`. `LinearError` and its struct variants are `#[non_exhaustive]`: match with a wildcard arm and `..`. Error variants:

- `Authentication { message, errors, .. }` — invalid, expired or revoked token (with a renewing token provider: after one renewal attempt)
- `Forbidden { message, errors, .. }` — insufficient permissions
- `RateLimited { retry_after, message, errors, status, info, .. }` — API rate limit hit; `info` is Linear's rate-limit state, and `retry_at()` says when to try again
- `GraphQL { errors, query_name, status, .. }` — other errors in the GraphQL response
- `MutationFailed { operation, payload, .. }` — a mutation returned `success: false`
- `Network(NetworkError)` — connection/transport failures: `is_connect()`, `is_timeout()`, `attempts()`, `may_have_applied()`; the reqwest error is its `source()`
- `HttpError { status, body, .. }` — a non-2xx response without GraphQL errors (a proxy page, an empty 502)
- `MissingData` — expected data path not found in response
- `AuthConfig` — auth configuration error (no token found)
- `Config` — invalid configuration (e.g. an endpoint URL that isn't https)
- `DownloadTooLarge { limit, received, .. }` — a download over `with_max_download_size` or the download's `.max_size(n)` (100 MiB by default)
- `DownloadRefused { host, allowed, .. }` — `linear_only()` refused a URL outside Linear's file host; no request was sent
- `Internal` — internal error (e.g. runtime creation failure, or a local write error in `to_writer`)

URLs inside errors carry no query string or fragment, so signed upload and download URLs never reach logs. `{:?}` of a `Client` shows `token: "<redacted>"`.

Every response is classified, whatever its HTTP status, by the GraphQL errors' `extensions.code` (`RATELIMITED`, `AUTHENTICATION_ERROR`, `FORBIDDEN`), then their `extensions.type`, then the HTTP status (401, 403, 429) — never by message text. Linear sends a rate limit as HTTP 400 with `RATELIMITED`, and an invalid query as HTTP 400 with `GRAPHQL_VALIDATION_FAILED`.

Helpers answer the common questions without string matching:

```rust
match client.issue::<Issue>("ENG-123".into()).await {
    Ok(issue) => { /* … */ }
    Err(e) if e.is_not_found() => { /* gone: skip it */ }
    Err(e) if e.is_rate_limited() => { /* wait and try again */ }
    Err(e) if e.code() == Some("INPUT_ERROR") => eprintln!("{}", e.user_message().unwrap_or("bad input")),
    Err(e) => return Err(e.into()),
}
```

- `is_not_found()`, `is_conflict()` (an entity with that id already exists: a create with a client-chosen `id` is idempotent), `is_rate_limited()`
- `code()`, `status()`, `user_message()`, `graphql_errors()`; each `GraphQLError` has `code()`, `error_type()`, `user_message()`, `is_user_error()`

### Partial results

GraphQL can answer with data *and* errors: when one field of one node fails, Linear nulls it and returns the rest. lineark still returns `Err(LinearError::GraphQL { .. })` (nothing silently succeeds), but the error carries the data it got, so a polling service can use the rows that worked:

```rust
match client.issues::<Row>().first(50).send().await {
    Ok(conn) => handle(conn.nodes),
    Err(e) => match e.partial_data::<Connection<Row>>() {
        Some(Ok(conn)) => {
            eprintln!("partial result: {:?}", e.graphql_errors()); // each error's `path` says what failed
            handle(conn.nodes)
        }
        _ => return Err(e.into()),
    },
}
```

`partial_data` is `Some(Err(_))` when the data doesn't fit your type (typically a non-`Option` field the failure nulled): lean types with `Option` fields survive partial results best. Only HTTP 2xx responses carry partial data; the CLI keeps failing on them.

### Timeouts and retries

Every GraphQL request has a 10 s connect timeout and a 60 s overall timeout; change the latter with `.with_timeout(Duration)`. File uploads and downloads aren't limited in total, but fail when no data arrives for that long.

Retries are off by default. `.with_max_retries(n)` retries transient failures up to `n` times, waiting 1, 3, 9, … s:

```rust
let client = Client::from_env()?.with_max_retries(3);
```

- Connect errors (nothing was sent) are retried for queries and mutations.
- A rate limit (HTTP 429, or HTTP 400 with `RATELIMITED`) waits `retry-after` if Linear sent it, else until the used-up budget resets, else backs off 1, 3, 9 s. **A limit that lifts more than 60 s later is not retried:** the error comes back at once, and `err.retry_at()` says when to try again.
- Timeouts and HTTP 502/503/504 (with or without a GraphQL error body) are retried for queries only. **A mutation is never retried after a timeout or 5xx**, since the write may already have been applied. Generated methods state whether they're a query or a mutation; a hand-written document passed to `execute` is read with the GraphQL grammar, and counts as a mutation if it contains any mutation, or if its head can't be parsed.

With retries on, the final error says how many attempts were made (`Network error after 4 attempts: …`), and a mutation that failed with a timeout or 5xx adds `the write may or may not have been applied; check before retrying`. Variants are kept: a network error reports both through `NetworkError::attempts()` and `may_have_applied()`.

## Rate limits

Linear meters requests and query complexity per hour, with different limits for API keys and OAuth apps (see [Linear's rate-limiting docs](https://linear.app/developers/rate-limiting); the numbers change). Every response reports what's left, and the client keeps the latest:

```rust
if let Some(info) = client.last_rate_limit() {
    // info.requests / info.complexity: Budget { limit, remaining, reset_at }
    // info.endpoint: the operation's own limit, if it has one
    // info.query_complexity: what the last query cost
    if let Some(until) = info.exhausted_until() {
        // A budget is used up: pause the work until `until`.
    }
}
```

`last_rate_limit()` is shared by a client's clones; with concurrent requests it's the last response received. A `LinearError::RateLimited` carries the same state in `info`, and `retry_at()` gives `retry-after` (if sent) or the reset of the used-up budget. The SDK doesn't throttle before a limit is hit: pacing is the caller's policy.

## Tracing

With the optional `tracing` feature (`lineark-sdk = { version = "…", features = ["tracing"] }`), the SDK emits [`tracing`](https://docs.rs/tracing) spans; without it, nothing is added.

| Span / event | Level | Fields |
|---|---|---|
| `lineark.graphql` (one per operation, around all its attempts) | `DEBUG` | `graphql.operation.name`, `graphql.operation.type` (`query`/`mutation`), `http.response.status_code`, `lineark.attempts`, `lineark.complexity`, `lineark.rate_limit.requests_remaining`, `lineark.rate_limit.complexity_remaining`, `error.type`, `error.code` |
| `retrying Linear request` (one per retry) | `WARN` | `attempt`, `wait_ms`, `error.type` |
| `lineark.upload` / `lineark.download` | `DEBUG` | `http.response.status_code`, `lineark.bytes`, `url.host` (downloads) |

Field names follow OpenTelemetry's semantic conventions, so `tracing-opentelemetry` exports them as is. **Never recorded:** the token, request variables, the document text, response bodies, URL paths or queries. The final error isn't logged (it's returned to you).

```rust
// tracing-subscriber = { version = "0.3", features = ["env-filter"] }
tracing_subscriber::fmt()
    .with_env_filter("lineark_sdk=debug")
    .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
    .init();
```

## HTTP client and endpoints

By default the SDK builds its own HTTP client: 10 s connect timeout, a read timeout, TLS through the system certificate store plus Mozilla's bundled roots (so a static binary works in a container without a CA bundle). To route Linear calls through your own proxy, pool, root certificates or middleware, pass your client. `lineark_sdk::http_client_builder()` starts from lineark's defaults:

```rust
use lineark_sdk::{reqwest, Client};
use std::time::Duration;

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let http = lineark_sdk::http_client_builder()
        .proxy(reqwest::Proxy::all("http://proxy:3128")?)
        .read_timeout(Duration::from_secs(60))
        .build()?;
    let client = Client::from_env()?.with_http_client(http);
    // …
    Ok(())
}
```

- It is used as is for every request (GraphQL, file upload and download, OAuth). lineark still sets the `User-Agent` on every request, and on GraphQL requests the overall timeout, `Content-Type` and `Authorization`; `with_timeout` doesn't replace your client. File uploads and downloads rely on the client's own connect and read timeouts, so give it a read timeout.
- `lineark_sdk::reqwest` is the re-exported reqwest version the SDK uses.
- `Client::with_user_agent("my-app/1.0")` names your product in front of lineark's: every request (file transfers included) sends `User-Agent: my-app/1.0 lineark-sdk/<version>`. A `User-Agent` default header on your own `reqwest::Client` is replaced by it. `ClientCredentials::with_user_agent` does the same for the OAuth requests.

The URLs the SDK talks to live in one type, `Endpoints` (GraphQL, OAuth token and revoke, and the file host trusted with the token on downloads):

```rust
use lineark_sdk::{Client, Endpoints};

// GraphQL at https://proxy.example.com/linear/graphql, OAuth under …/linear/oauth/…
let client = Client::from_env()?.with_api_base("https://proxy.example.com/linear")?;
// Or everything explicitly, e.g. a mock server in your own tests:
let endpoints = Endpoints::from_api_base("http://127.0.0.1:8080")?.with_uploads_origin("http://127.0.0.1:8081")?;
let client = Client::from_env()?.with_endpoints(endpoints);
```

URLs must be `https`; plain `http` is accepted only for loopback hosts (`localhost`, `127.0.0.0/8`, `::1`), so a typo can't send the token in clear text. Credentials, queries and fragments in the URL are refused, and so is a base that ends in `/graphql` (pass the base, not the GraphQL URL). `with_api_base` replaces all the endpoints, including a custom uploads origin. An invalid URL is `LinearError::Config`.

## Low-level: `execute`

`Client::execute` and `Client::execute_connection` send a GraphQL document you write, with the same transport, retries, rate-limit handling and errors as the generated methods. Prefer the generated method: every root operation has one, and several of them go in one request with a [batch](#batching). Use `execute` only for a document codegen doesn't build. You own the query text: nothing checks it against the schema, and it isn't part of lineark's stable API, so a schema change can break it without a compile error.

## Codegen

All types, enums, inputs, and every root query and mutation are generated from Linear's official GraphQL schema. The generated code lives in `src/generated/` and is checked in for reproducible builds.

## License

MIT
