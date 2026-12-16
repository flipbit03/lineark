# Architecture

lineark is four crates that form a clean pipeline:

- **lineark-codegen** reads Linear API's GraphQL schema and generates typed Rust code into the SDK
- **lineark-sdk** combines a small hand-written core with the generated types, queries, and mutations into a cohesive and reusable client library
- **lineark-derive** provides `#[derive(GraphQLFields)]` — a proc macro for custom lean types with zero overfetching (re-exported by `lineark-sdk`, no extra dependency needed)
- **lineark** consumes the SDK as a normal library — zero GraphQL, typed method calls with custom lean types via `#[derive(GraphQLFields)]`

## The Big Picture

```mermaid
graph TD
    subgraph "Schema Sources"
        Schema["schema.graphql<br/><i>Linear's GraphQL SDL</i>"]
        Ops["operations.toml<br/><i>renames + exclude</i>"]
    end

    Codegen["lineark-codegen"]
    Schema & Ops --> Codegen

    Derive["lineark-derive<br/><i>#[derive(GraphQLFields)]</i>"]

    subgraph SDK["lineark-sdk"]
        Generated["generated/<br/><i>types, queries, mutations,<br/>client_impl</i>"]
        FieldSel["field_selection.rs<br/><i>GraphQLFields trait</i>"]
    end

    Codegen -- "writes .rs files" --> Generated
    Derive -- "proc macro" --> SDK

    CLI["lineark CLI"]
    CLI -- "client.issues().filter(f).send()" --> SDK

    API["Linear GraphQL API"]
    SDK -- "HTTP POST" --> API
```

## Code Generation Pipeline

The codegen crate parses Linear's GraphQL schema (vendored as `schema.graphql`) using `apollo-parser`, then emits eight Rust source files into the SDK:

```mermaid
graph TD
    SDL["schema.graphql<br/><i>Linear's GraphQL SDL</i>"]
    TOML["operations.toml<br/><i>renames + exclude</i>"]

    SDL & TOML --> Parse["parser::parse()<br/><i>apollo-parser CST → simplified structs</i>"]

    Parse --> Always & Ops

    subgraph "Types (full schema)"
        Always["emit_scalars · emit_enums<br/>emit_types · emit_inputs<br/>emit_field_args"]
    end

    subgraph "Operations (every root field, minus [exclude])"
        Ops["emit_queries · emit_mutations<br/>emit_nested"]
    end

    Always --> Out1["scalars.rs · enums.rs<br/>types.rs · inputs.rs<br/>args.rs"]
    Ops --> Out2["queries.rs · mutations.rs<br/>client_impl.rs"]

    Out1 & Out2 --> FMT["prettyplease + cargo fmt"]
    FMT --> Dir["lineark-sdk/src/generated/"]
```

Everything is generated from the schema: types, enums, scalars, inputs, and **every root query and mutation**. `operations.toml` holds only exceptions, and `operations::resolve` checks each key against the schema: `[queries]`/`[mutations]` rename a method (`viewer = "whoami"`, and `projectUpdate = "project_update_by_id"` / `initiativeUpdate = "initiative_update_by_id"`, whose default names the mutations own), and `[exclude]` lists operations codegen can't express, each with its reason (today `issueRepositorySuggestions`, whose payload has nothing scalar to select). A key that names no root field, or one both renamed and excluded, is an error. Codegen picks each result shape from the schema (a connection when the object has `nodes` and `pageInfo`, `Vec<T>` for a list, `T` otherwise) and refuses what it can't express yet (non-object mutation results, results with no scalar fields to select): a refused operation that isn't in `[exclude]` fails codegen with the refusal's message. An interface or union result is generic over that type (`notifications` → `T: GraphQLFields<FullType = Notification>`), and a mutation payload's interface-typed field is its entity, like an object-typed one. An operation Linear marks `@deprecated` gets `#[deprecated(note = "<reason>")]` on its standalone function (or builder constructor) and its `Client` method, which calls the function under `#[allow(deprecated)]`; fields of generated types are not marked. Codegen also checks the generated method names across the whole schema: two operations that would produce the same `Client` method, or one that would reuse a hand-written `Client` method name, make codegen panic, and the fix is a rename in `operations.toml`.

`emit_nested` adds one builder per (root lookup, connection field) pair: `history_of_issue(id)` for `issue(id) { history(…) }`. A pair is eligible when the root query returns a single object, is not `@deprecated`, and takes only required arguments (or none), and the field returns a connection taking `first` and `after` (interface and union nodes included); a deprecated field gets `#[deprecated]`. Roots with optional arguments, deprecated roots and roots in `[exclude]` are skipped, and codegen prints the skipped pairs. The method is `<field>_of_<root>`; `operations.toml`'s `[nested]` table only renames (`"issue.history" = "issue_history"` or `{ rename = "…" }`), and a key that names no generated pair makes codegen panic. The builder keeps the field's arguments in its `args.rs` struct (setters write `self.args.<arg>`), sends them under their own names through `field_selection::own_arguments` (codegen asserts the root and the field share no argument name), declares `T::arguments()` like every operation, implements `PageSource` for `all()`/`pages()`, and, like every generated request, is an `Operation` whose root field is `issue(id: …) { history(…) { … } }`, so each page (or a batch part) decodes the connection from the root's value. Its method names go through the same duplicate checks as root operations.

`emit_types` emits interfaces and unions too. An interface becomes a struct like an object type, plus `typename: Option<String>` (`__typename`); its full selection is `__typename` and its scalar fields. A union becomes an enum tagged by `__typename` (`#[serde(tag = "__typename")]`), one newtype variant per member and `#[serde(other)] Unknown`; its full selection is `__typename ... on M { <M's scalars> }` per member. Fields typed as an interface or union are included in structs, and the `Box` analysis treats interfaces and unions as nodes (a union has an edge to each member; a variant is `Box<M>` when `M` reaches the union). For every `implements` entry (inherited interfaces included) and every union member, it emits `impl PossibleType<Abstract> for Possible { const TYPE_NAME: &'static str = "Possible"; }`: the derive's `#[graphql(on = X)]` uses `<X as PossibleType<FullType>>::TYPE_NAME` both as the compile-time check and as the name in `... on X { … }`.

`emit_types` also emits a `ConnectionOf` link for every `*Connection` object type whose `nodes` are an object type or an interface (`NotificationConnection`; `impl ConnectionOf for IssueLabel { type Connection = IssueLabelConnection; }`; codegen panics if a node type has two connection types). The link gives the hand-written `Connection<T>` its `GraphQLFields::FullType`, so a lean type can hold `#[graphql(nested)] labels: Connection<LabelRow>`. Every connection selection, root or nested, selects all four `PageInfo` fields through `<PageInfo as GraphQLFields>::selection()`.

Queries and mutations share one argument rule (`emit_args.rs`): an operation with a nullable argument gets a builder (`IssuesQueryBuilder`, `IssueDeleteMutationBuilder`) whose constructor takes the required arguments and whose setters take the optional ones, then `.send()` runs it; an unset optional argument is left out of the variables. An operation whose arguments are all required gets a request struct (`IssueQuery`, `CommentDeleteMutation`) whose constructor takes them all. Argument types come from the same scalar mapping as types and inputs (`DateTime` → `chrono::DateTime<Utc>`; the date-or-duration scalars `DateTimeOrDuration`, `TimelessDateOrDuration` and `Duration` → the hand-written `time_scalars::{DateTimeOrDuration, TimelessDateOrDuration, IsoDuration}`). A mutation's result is the first object-typed field of its payload (`issue`, `uploadFile`, …), and the mutation is generic over its selection; a payload without one (`DeletePayload`) is returned as the generated payload type. Either way `success: false` is `LinearError::MutationFailed`, never an `Ok`. Builder type names are checked for uniqueness like method names.

`emit_field_args` writes `args.rs`: one struct per object field that takes arguments (`Issue.labels` → `IssueLabelsArgs`, one `Option` per argument, with Rust types as for root arguments), implementing `FieldArguments` (the set arguments with their declared GraphQL types). `emit_types` adds a hidden constructor on the owner type (`Issue::__args_labels()`), through which `#[derive(GraphQLFields)]` finds the struct for `#[graphql(nested, args(first = 250))]`; an unknown argument or a wrong value type is then an ordinary compile error. `emit_types` also gives every object and interface type a hidden `__field_<name>` const per field (`User::__field_assignedIssues`), named after the exact GraphQL name: the derive names it for each field it checks, so a schema name spelled differently (`field = "assigned_issues"`) is a compile error even though the snake_case struct field exists. The derive names a field's variables `<field>_<hash>_<argument>`; codegen panics if any type, field or argument name in the schema contains `_`, so they can't clash with root variables.

Every generated operation that sends a selection also declares the selection's variables: it calls `field_selection::declare(T::arguments(), &mut variables)` and builds its header at run time from the root arguments' definitions and those declarations (`query Issue_ReadIssue($id: String!, $labels_69eec81a_first: Int)`). A selection without nested arguments sends the same text as before. The `every_operation_declares_nested_arguments` codegen test checks the rule over the generated files.

Every generated operation is a request value (`emit_request.rs`): its struct or builder implements the hand-written `batch::Operation` trait (`render(prefix)` returns the root field's text with every root variable renamed `<prefix><name>`, plus its declarations and values; `decode` turns the root field's value into the result, for a mutation with the `success` check and the entity extraction; `Kind` is `QueryKind` or `MutationKind`) and `IntoFuture`, and has `send()`. A request sent alone (`send()`, `.await`, each page of `all()`/`pages()`) renders with no prefix and returns a `batch::RequestFuture` (one hand-written future type for every operation, so generated code has no `async` of its own), which wraps the field in `query|mutation <name>(<declarations>) { … }` and sends it through `Client::execute_at` with the kind from the type and the root field as data path; the `single_requests_send_pinned_bodies` offline test pins those bodies. `batch.rs` also holds `Batch` (`Client::query_batch()` / `mutation_batch()`): `add` renders part `i` with prefix `q{i}_` under the alias `q{i}` (nested-argument variables, named `<field>_<hash>_<arg>`, are shared and declared once; they can't equal a `q<i>_<arg>` name, since schema names have no `_`), `send` sends one document through the same `execute_at` with the whole `data` as path, and `BatchResult::take` decodes a part through its typed `Handle`. Errors whose `path[0]` is a part's alias (and that aren't a rate limit or a refused credential, with a status other than 401/403/429/5xx) are routed to their part inside `execute_once`, before `classify` would make them the whole request's: `execute_at` (given the batch's part count) returns `{ data, errors, status }`, and `take` classifies each part's errors with the response's status (`classify_errors`, so a `FORBIDDEN` entity is that part's `Forbidden`). When an error nulled `data` (Linear's root fields are non-null), the other parts' `take` says which part caused it. Single requests pass `0` parts and are unaffected.

Generated operations don't hard-code their name: the emitted code asks `Client::op_name::<T>(root)` at run time, which gives `<RootField>_<SelectionType>` (or the caller's `with_operation_name` override); mutations that return their payload type have no selection type and use the bare root name (`CommentDelete`, via `op_name_plain`). The same name goes into the document and into the request's `operationName`.

## SDK Structure

lineark-sdk is a thin hand-written layer (transport, auth, errors, pagination, the derive) glued to code generated directly from Linear's GraphQL schema. Anything that can be derived from the schema is generated, never hand-written. Its structure:

```mermaid
graph TD
    Consumer["Your code calls:<br/><b>client.issues().filter(f).first(50).send()</b>"]

    Consumer --> Impl

    subgraph lineark-sdk
        Impl["client_impl.rs<br/><i>impl Client — thin delegation<br/>generated by codegen</i>"]
        Impl --> QM

        subgraph "Generated by codegen"
            QM["queries.rs / mutations.rs<br/><i>generic fns + builders<br/>T: DeserializeOwned + GraphQLFields</i>"]
            Types["types.rs / inputs.rs / enums.rs / args.rs<br/><i>Issue, Team, IssueCreateInput,<br/>IssueFilter, IssuePriority, IssueLabelsArgs, ...<br/>+ impl GraphQLFields for each type</i>"]
        end

        QM -- "uses types for<br/>args and return values" --> Types
        QM --> Batch
        Batch --> Client

        subgraph "Hand-written"
            Client["client.rs — Client struct<br/><i>execute() · execute_connection()</i>"]
            Batch["batch.rs — Operation · Batch<br/><i>render / decode, one request</i>"]
            Support["auth.rs · endpoints.rs · error.rs<br/>pagination.rs (Connection, all() / pages()) · field_selection.rs"]
        end

        Client --> Support
    end

    Client -- "HTTP POST" --> API["Linear GraphQL API"]
```

The key trick: `Client` is defined in hand-written `client.rs`, but codegen adds methods to it via a separate `impl Client` block in `client_impl.rs`. Rust's open `impl` blocks make this seamless — consumers see one unified `Client` type with both hand-written and generated methods.

`telemetry.rs` is the only module that knows about `tracing` (optional feature `tracing`): one span per GraphQL operation and file transfer; without the feature its functions are empty inlined stubs, so the rest of the SDK has no `cfg`.

`auth.rs` holds the token providers: `Client` asks its `TokenProvider` (shared by clones) for a `Credential` before each request, sends it with its scheme (API key as is, OAuth `Bearer`), and retries once after a provider renews a refused credential.

`oauth/` is the built-in provider for OAuth apps (`oauth/store.rs` keeps its token across restarts: `TokenStore`, `FileTokenStore`): `ClientCredentials` fetches app-actor tokens (client credentials grant), renews them before expiry, falls back to narrower scopes, and revokes the tokens it replaces.

`examples/` holds runnable programs that use only the public API, linted in CI: `app_service.rs` is a long-running OAuth app service (feature `tracing`) that ties client credentials, the token store, retries, idempotent creates, rate limits and nested paging together.

`endpoints.rs` holds every URL the SDK talks to (`Endpoints`: GraphQL, OAuth, the file host), and `Client::with_http_client` lets a caller supply its own reqwest client.

`pagination.rs` holds `Connection`/`PageInfo` and the paging loop behind every connection builder's `.all(cap)` and `.pages()`: codegen only implements a hidden `PageSource` trait per builder (one page for a given `after`), so the cursor loop and the truncation rule live in one tested place.

`error.rs` classifies every response that isn't a success by its GraphQL errors' `extensions.code`, then `extensions.type`, then the HTTP status, whatever that status is; never by message text.

All query/mutation methods are generic over `T: DeserializeOwned + GraphQLFields`. The generated types implement `GraphQLFields` automatically (via codegen), and consumers can define custom lean structs with `#[derive(GraphQLFields)]` to fetch only the fields they need — the derive macro is re-exported by `lineark-sdk`, so `use lineark_sdk::GraphQLFields` gives you both the trait and the macro with no extra dependency. Custom types must include `#[graphql(full_type = X)]` pointing to the corresponding generated type — this is required for the query's type constraint and also validates fields at compile time, including the type of nested fields (the field's type with its leaf replaced by the leaf's `FullType` and `Box` dropped must be `FieldCompatible` with the full type's field; wrappers are recognised as written, so not through type aliases). Unknown or malformed `#[graphql(…)]` keys are compile errors, and the generated impl names `::lineark_sdk::GraphQLFields`, so the trait needn't be imported. Arguments on nested fields (`#[graphql(nested, args(first = 250))]`) fill the field's generated args struct; `GraphQLFields::arguments()` lists them as variables (`Option`, `Vec`, `Connection<T>` and the CLI's `Nodes<T>` forward it), and every operation's header declares them. The derive's compile errors are pinned by trybuild cases in `crates/lineark-sdk/tests/compile_fail/`.

## How the CLI Plugs In

The CLI is a pure consumer of the SDK. It has **zero GraphQL strings**: it calls generated methods only, never `Client::execute*`, and no command or flag takes GraphQL text (the `cli_never_sends_raw_graphql` offline test enforces it). It uses custom lean types with `#[derive(GraphQLFields)]` to fetch only the fields it needs. Name resolution (`--team`, `--labels`, `me`, …) never selects a full generated type, so a field Linear removes can only break the command that prints it. Display commands that print a whole entity (`cycles list/read`, `users list`, `teams list`, `documents read`, `project-milestones read`) deliberately keep their full types so nothing is hidden. The `no_full_types_outside_display` test in [`crates/lineark/tests/offline.rs`](../crates/lineark/tests/offline.rs) enforces this with an explicit allowlist:

```mermaid
sequenceDiagram
    participant User
    participant CLI as lineark CLI
    participant SDK as lineark-sdk
    participant API as Linear API

    User->>CLI: lineark issues list --team ENG --mine
    CLI->>CLI: Parse args (clap)
    CLI->>SDK: resolve_team_id("ENG")
    SDK->>API: teams(first: 250)
    API-->>SDK: Connection<TeamRef>
    SDK-->>CLI: team UUID

    CLI->>CLI: Build IssueFilter via serde_json
    CLI->>SDK: client.issues::<IssueRow>().filter(f).first(50).send()
    SDK->>SDK: Build GraphQL query + variables
    SDK->>API: POST /graphql
    API-->>SDK: JSON response
    SDK-->>SDK: Deserialize into Connection<IssueRow>
    SDK-->>CLI: Connection<IssueRow>

    CLI->>CLI: Format as table or JSON
    CLI-->>User: Output
```

Each CLI command module follows the same pattern:

1. Parse command-line args
2. Resolve human-friendly names to UUIDs (teams, users, labels, projects, cycles, issues)
3. Call SDK builder methods
4. Format output (tables for terminal, JSON when piped)

CLI behavior that depends on Linear's responses is tested offline against a mock Linear: the `test-hooks` cargo feature (off by default, never in release builds) lets `LINEARK_TEST_API_BASE` point the binary at a wiremock server, and the `mock` test target (`crates/lineark/tests/mock.rs`) requires it.
