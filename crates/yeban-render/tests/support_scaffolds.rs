//! Cargo test target for the two L1 support scaffolds.
//!
//! The implementation files live under `examples/support/` because they are
//! shared with the standalone scaffolds. Wiring them here makes their 38
//! `#[test]` cases part of `cargo test -p yeban-render`.

#[path = "../examples/support/l1_digest_record_tests.rs"]
mod l1_digest_record_tests;

#[path = "../examples/support/l1_receipt_tests.rs"]
mod l1_receipt_tests;
