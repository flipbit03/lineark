#![recursion_limit = "256"]

// `#[derive(GraphQLFields)]` names `::lineark_sdk`; this lets the SDK use it too.
extern crate self as lineark_sdk;

pub mod auth;
pub mod batch;
pub mod client;
mod document;
pub mod endpoints;
pub mod error;
pub mod field_selection;
pub mod field_update;
pub mod generated;
pub mod helpers;
pub mod oauth;
pub mod pagination;
pub mod rate_limit;
mod retry;
pub mod strict;
mod telemetry;
pub mod time_scalars;

// Re-export key types at crate root for convenience.
pub use auth::{AuthScheme, BoxFuture, Credential, StaticToken, TokenProvider};
pub use batch::{Batch, BatchResult, Handle, MutationKind, QueryKind, RequestFuture};
pub use client::{http_client_builder, Client};
pub use endpoints::Endpoints;
pub use error::{LinearError, NetworkError, PartialData};
pub use field_selection::Argument;
pub use field_selection::ConnectionOf;
pub use field_selection::FieldCompatible;
pub use field_selection::GraphQLFields;
pub use field_selection::PossibleType;
pub use field_update::MaybeUndefined;
pub use lineark_derive::GraphQLFields;
pub use oauth::{ClientCredentials, FileTokenStore, StoredToken, TokenStore};
pub use pagination::{Collected, Connection, PageInfo, Pages};
pub use rate_limit::RateLimitInfo;
/// The reqwest version lineark uses, to build a client for [`Client::with_http_client`].
pub use reqwest;
pub use time_scalars::{DateTimeOrDuration, IsoDuration, TimelessDateOrDuration};
