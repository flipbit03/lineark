//! What kind of operation a GraphQL document holds, and its name.
//!
//! Generated code states the kind itself. Documents written by callers and passed to
//! [`Client::execute`](crate::Client::execute) are read here, with the GraphQL lexical
//! grammar: ignored tokens (whitespace, commas, a BOM, `#` comments), fragment
//! definitions, strings and block strings. Only the head of each definition is read;
//! selection sets are skipped by matching braces.
//!
//! When the document can't be read, it counts as a mutation: a mutation is never
//! resent after a timeout or 5xx, so the doubt costs at most a retry, never a
//! duplicate write.

/// Whether a request reads or writes, which decides its retry policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperationKind {
    /// A query (or a subscription): safe to resend.
    Query,
    /// A mutation: never resent after a timeout or 5xx.
    Mutation,
}

/// The kind and name of a document's operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentHead {
    /// `Mutation` if any operation is a mutation, or if the document can't be read.
    pub(crate) kind: OperationKind,
    /// The name of the document's only operation (`None` when it's anonymous, or when
    /// the document holds several operations).
    pub(crate) name: Option<String>,
}

/// Read the kind and name of `doc`'s operation(s).
pub(crate) fn document_head(doc: &str) -> DocumentHead {
    try_document_head(doc).unwrap_or(DocumentHead {
        kind: OperationKind::Mutation,
        name: None,
    })
}

/// Like [`document_head`], but `None` when the document can't be read.
pub(crate) fn try_document_head(doc: &str) -> Option<DocumentHead> {
    let mut s = Scanner {
        c: doc.chars().collect(),
        i: 0,
    };
    let mut ops: Vec<(OperationKind, Option<String>)> = Vec::new();
    loop {
        s.skip_ignored();
        match s.peek() {
            None => break,
            Some('{') => {
                s.skip_block()?;
                ops.push((OperationKind::Query, None));
                continue;
            }
            _ => {}
        }
        let kind = match s.name()?.as_str() {
            "query" | "subscription" => Some(OperationKind::Query),
            "mutation" => Some(OperationKind::Mutation),
            "fragment" => None,
            _ => return None,
        };
        let name = match kind {
            Some(_) => {
                s.skip_ignored();
                s.name()
            }
            None => None,
        };
        s.skip_definition_body()?;
        if let Some(kind) = kind {
            ops.push((kind, name));
        }
    }
    let kind = match ops.is_empty() {
        true => return None,
        false if ops.iter().any(|(k, _)| *k == OperationKind::Mutation) => OperationKind::Mutation,
        false => OperationKind::Query,
    };
    let name = match ops.as_slice() {
        [(_, name)] => name.clone(),
        _ => None,
    };
    Some(DocumentHead { kind, name })
}

struct Scanner {
    c: Vec<char>,
    i: usize,
}

impl Scanner {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    /// Skip whitespace, line terminators, commas, BOMs and `#` comments.
    fn skip_ignored(&mut self) {
        while let Some(ch) = self.peek() {
            match ch {
                ' ' | '\t' | '\n' | '\r' | ',' | '\u{FEFF}' => self.i += 1,
                '#' => {
                    while !matches!(self.peek(), None | Some('\n') | Some('\r')) {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    /// Read a name (`[_A-Za-z][_0-9A-Za-z]*`), or nothing if none starts here.
    fn name(&mut self) -> Option<String> {
        let start = self.i;
        if !matches!(self.peek(), Some(ch) if ch == '_' || ch.is_ascii_alphabetic()) {
            return None;
        }
        while matches!(self.peek(), Some(ch) if ch == '_' || ch.is_ascii_alphanumeric()) {
            self.i += 1;
        }
        Some(self.c[start..self.i].iter().collect())
    }

    /// Skip a string value (`"…"` with escapes, or a block string `"""…"""`).
    fn skip_string(&mut self) -> Option<()> {
        if self.c.get(self.i..self.i + 3) == Some(&['"', '"', '"']) {
            self.i += 3;
            loop {
                match self.peek()? {
                    '\\' if self.c.get(self.i + 1..self.i + 4) == Some(&['"', '"', '"']) => {
                        self.i += 4
                    }
                    '"' if self.c.get(self.i..self.i + 3) == Some(&['"', '"', '"']) => {
                        self.i += 3;
                        return Some(());
                    }
                    _ => self.i += 1,
                }
            }
        }
        self.i += 1;
        loop {
            match self.peek()? {
                '\\' => self.i += 2,
                '"' => {
                    self.i += 1;
                    return Some(());
                }
                '\n' | '\r' => return None,
                _ => self.i += 1,
            }
        }
    }

    /// Skip the rest of a definition: variables, type condition and directives up to
    /// the selection set (arguments may hold `{` in object values), then the set.
    fn skip_definition_body(&mut self) -> Option<()> {
        let mut parens = 0usize;
        loop {
            self.skip_ignored();
            match self.peek()? {
                '"' => self.skip_string()?,
                '(' => {
                    parens += 1;
                    self.i += 1;
                }
                ')' => {
                    parens = parens.checked_sub(1)?;
                    self.i += 1;
                }
                '{' if parens == 0 => return self.skip_block(),
                _ => self.i += 1,
            }
        }
    }

    /// Skip a `{ … }` block, matching braces outside strings and comments.
    fn skip_block(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            self.skip_ignored();
            match self.peek()? {
                '"' => self.skip_string()?,
                '{' => {
                    depth += 1;
                    self.i += 1;
                }
                '}' => {
                    depth = depth.checked_sub(1)?;
                    self.i += 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                _ => self.i += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OperationKind::{Mutation, Query};

    fn head(doc: &str) -> (OperationKind, Option<String>) {
        let h = document_head(doc);
        (h.kind, h.name)
    }

    fn named(kind: OperationKind, name: &str) -> (OperationKind, Option<String>) {
        (kind, Some(name.to_string()))
    }

    #[test]
    fn plain_query_and_mutation() {
        assert_eq!(head("query A { x }"), named(Query, "A"));
        assert_eq!(head("mutation B { y }"), named(Mutation, "B"));
        assert_eq!(
            head("mutation IssueCreate($input: IssueCreateInput!) { issueCreate(input: $input) { success } }"),
            named(Mutation, "IssueCreate")
        );
        assert_eq!(head("query { viewer { id } }"), (Query, None));
    }

    #[test]
    fn anonymous_shorthand_is_query() {
        assert_eq!(head("{ viewer { id } }"), (Query, None));
    }

    #[test]
    fn leading_comment_mutation() {
        assert_eq!(
            head("# note\n mutation M { commentCreate(input: {}) { success } }"),
            named(Mutation, "M")
        );
        // A comment that holds braces and keywords.
        assert_eq!(
            head("# query Q { {\nmutation M { x }"),
            named(Mutation, "M")
        );
    }

    #[test]
    fn fragment_first_mutation() {
        assert_eq!(
            head(
                "fragment F on Comment { id body } \
                 mutation M { commentCreate(input: { body: \"hi\" }) { comment { ...F } } }"
            ),
            named(Mutation, "M")
        );
    }

    #[test]
    fn brace_inside_string_in_fragment() {
        assert_eq!(
            head("fragment F on X { a(s: \"a { b\") { id } } mutation M { y }"),
            named(Mutation, "M")
        );
        assert_eq!(
            head("fragment F on X { a(s: \"\"\"x } y\"\"\") { id } } mutation M { y }"),
            named(Mutation, "M")
        );
        assert_eq!(
            head("fragment F on X { a(s: \"q \\\" } \") { id } } mutation M { y }"),
            named(Mutation, "M")
        );
        // A brace in a comment inside a selection set.
        assert_eq!(
            head("fragment F on X { id # }\n } mutation M { y }"),
            named(Mutation, "M")
        );
    }

    #[test]
    fn bom_and_commas_are_ignored() {
        assert_eq!(head("\u{FEFF},, query Q { x }"), named(Query, "Q"));
        assert_eq!(head("\u{FEFF}\r\n\tmutation,M { y }"), named(Mutation, "M"));
    }

    #[test]
    fn variables_and_directives_before_the_selection_set() {
        assert_eq!(
            head("query Q($f: IssueFilter = { title: { eq: \"}\" } }) @dir(a: 1) { issues(filter: $f) { nodes { id } } }"),
            named(Query, "Q")
        );
    }

    #[test]
    fn multi_operation_with_any_mutation_is_mutation() {
        assert_eq!(head("query A { x } mutation B { y }"), (Mutation, None));
        assert_eq!(head("query A { x } query B { y }"), (Query, None));
    }

    #[test]
    fn unbalanced_braces_is_mutation() {
        assert_eq!(
            head("fragment F on X { id mutation M { y }"),
            (Mutation, None)
        );
        assert_eq!(head("query Q { x } }"), (Mutation, None));
        assert_eq!(head("query Q { a(s: \"unterminated) }"), (Mutation, None));
    }

    #[test]
    fn no_operation_is_mutation() {
        assert_eq!(head("fragment F on X { id }"), (Mutation, None));
        assert_eq!(head(""), (Mutation, None));
        assert_eq!(head("   # only a comment"), (Mutation, None));
        assert_eq!(head("type Foo { id: ID }"), (Mutation, None));
    }

    #[test]
    fn subscription_is_not_mutation() {
        assert_eq!(
            head("subscription S { issueUpdates { id } }"),
            named(Query, "S")
        );
    }
}
