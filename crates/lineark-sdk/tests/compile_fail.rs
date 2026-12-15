//! Compile-time validation tests for `#[derive(GraphQLFields)]`.

#[test]
fn compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/compile_fail/*.rs");
}
