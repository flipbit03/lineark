//! What every generated operation shares: it is a request value (a struct, or a
//! builder with setters) that implements `lineark_sdk::batch::Operation` (render
//! its root field with variables renamed by a prefix, decode its result) and
//! `IntoFuture`, and has `send()`. `send()` and `.await` render with no prefix and
//! return a `batch::RequestFuture`, the one path to `Client::execute_at`; a
//! `Batch` renders the same value with a `q<i>_` prefix under an alias.

use crate::emit_args::ArgInfo;
use proc_macro2::{Ident, TokenStream};
use quote::quote;

/// Query or mutation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Query,
    Mutation,
}

/// One generated request type.
pub struct Request {
    /// The struct (`IssueQuery`, `IssuesQueryBuilder`, `CommentDeleteMutation`).
    pub name: Ident,
    /// The bound of `T`, or `None` for a type without `T` (payload mutations).
    pub bound: Option<TokenStream>,
    pub kind: Kind,
    /// `T`, `Option<T>`, `Vec<T>`, `Connection<T>`, or the payload type.
    pub output: TokenStream,
    /// The root field (`issue`): the data path of a request sent alone.
    pub root: String,
    /// The operation name, from `self.client`.
    pub op_name: TokenStream,
    /// Builds the `crate::batch::Rendered` from `&self` and `prefix: &str` (and,
    /// for a paged builder, `after: Option<String>`).
    pub render: TokenStream,
    /// For a connection builder that pages: the builder's own `after`. Its
    /// `render` then reads the local `after`, and the builder gets `fetch`.
    pub paged_after: Option<TokenStream>,
    /// The result from `value: serde_json::Value`.
    pub decode: TokenStream,
    /// `Operation::partial` from `value`, when not the default.
    pub partial: Option<TokenStream>,
}

impl Request {
    /// `impl<'a, T: bound> <trait> for Name<'a, T>` (or `<'a>`), with `extra`
    /// bounds on `T`.
    fn impl_head(&self, tr: TokenStream, extra: TokenStream) -> TokenStream {
        let name = &self.name;
        match &self.bound {
            Some(bound) => quote! { impl<'a, T: #bound #extra> #tr for #name<'a, T> },
            None => quote! { impl<'a> #tr for #name<'a> },
        }
    }

    /// `send()` (and for a paged builder `render_page()` and `fetch()`), for the
    /// type's inherent impl. No `async`: the future is the hand-written
    /// `RequestFuture`, the same type for every operation.
    pub fn methods(&self) -> TokenStream {
        let output = &self.output;
        let op_name = &self.op_name;
        match &self.paged_after {
            None => quote! {
                pub fn send(self) -> crate::batch::RequestFuture<'a, #output> {
                    let rendered = crate::batch::Operation::render(&self, "");
                    crate::batch::RequestFuture::new::<Self>(self.client, #op_name, rendered)
                }
            },
            Some(after) => {
                let render = &self.render;
                quote! {
                    pub fn send(self) -> crate::batch::RequestFuture<'a, #output> {
                        self.fetch(#after)
                    }

                    /// The root field, with `after` in place of the builder's own.
                    fn render_page(&self, prefix: &str, after: Option<String>) -> crate::batch::Rendered {
                        #render
                    }

                    /// One page: the builder's arguments, with `after` in place of its own.
                    fn fetch(&self, after: Option<String>) -> crate::batch::RequestFuture<'a, #output> {
                        let rendered = self.render_page("", after);
                        crate::batch::RequestFuture::new::<Self>(self.client, #op_name, rendered)
                    }
                }
            }
        }
    }

    /// `impl Operation` and `impl IntoFuture`.
    pub fn trait_impls(&self) -> TokenStream {
        let output = &self.output;
        let root = &self.root;
        let kind = match self.kind {
            Kind::Query => quote! { crate::batch::QueryKind },
            Kind::Mutation => quote! { crate::batch::MutationKind },
        };
        let render = match &self.paged_after {
            None => self.render.clone(),
            Some(after) => quote! { self.render_page(prefix, #after) },
        };
        let decode = &self.decode;
        let partial = self.partial.as_ref().map(|partial| {
            quote! {
                fn partial(value: serde_json::Value) -> Option<serde_json::Value> {
                    #partial
                }
            }
        });
        let operation_head = self.impl_head(quote! { crate::batch::Operation }, quote! {});
        let future_head = self.impl_head(quote! { std::future::IntoFuture }, quote! {});
        quote! {
            #operation_head {
                type Kind = #kind;
                type Output = #output;
                const ROOT: &'static str = #root;

                fn render(&self, prefix: &str) -> crate::batch::Rendered {
                    #render
                }

                fn decode(value: serde_json::Value) -> Result<#output, LinearError> {
                    #decode
                }

                #partial
            }

            #future_head {
                type Output = Result<#output, LinearError>;
                type IntoFuture = crate::batch::RequestFuture<'a, #output>;

                fn into_future(self) -> Self::IntoFuture {
                    self.send()
                }
            }
        }
    }
}

/// `crate::batch::root_args(prefix, &[("id", "String!"), …])`: the root field's
/// call and the declarations of its arguments, all of them (an unset optional
/// argument is declared and left out of the variables).
pub fn root_args(args: &[ArgInfo]) -> TokenStream {
    let pairs = args.iter().map(|a| {
        let name = &a.gql_name;
        let ty = &a.gql_type_str;
        quote! { (#name, #ty) }
    });
    quote! { crate::batch::root_args(prefix, &[#(#pairs),*]) }
}

/// The body of `render` for a root field whose call is `call` (from
/// [`root_args`]): `variables` (`let mut map = …;`) first, then the nested
/// arguments of `selection_type`'s selection. `format` takes the call, then
/// `selection_args`.
pub fn render_body(
    variables: TokenStream,
    args: &[ArgInfo],
    selection_type: &TokenStream,
    format: &str,
    selection_args: TokenStream,
) -> TokenStream {
    let root_args = root_args(args);
    quote! {
        #variables
        let (call, mut declarations) = #root_args;
        declarations.extend(crate::field_selection::declare(
            <#selection_type as crate::field_selection::GraphQLFields>::arguments(),
            &mut map,
        ));
        crate::batch::Rendered {
            field: format!(#format, call, #selection_args),
            declarations,
            variables: map,
        }
    }
}
