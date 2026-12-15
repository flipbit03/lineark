//! A per-test async runtime for the online test binaries.
//!
//! The online binaries run on libtest (through test-with's sync path), so each test is a
//! plain `fn`. A test that needs async wraps its body in [`block_on`], which runs it on a
//! fresh current-thread tokio runtime: tests don't share leftover tasks, the same way each
//! RAII guard's `Drop` runs its own runtime.

use std::future::Future;

/// Run `f` to completion on a fresh current-thread tokio runtime (IO and time enabled).
pub fn block_on<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build a tokio runtime for the test")
        .block_on(f)
}
