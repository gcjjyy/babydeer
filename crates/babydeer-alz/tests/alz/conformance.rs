//! What the engine expects of every writable format.

use babydeer_core::testing::Conformance;

#[test]
fn alz_conforms() {
    Conformance::with_engine(super::engine(), "alz").all(800);
}
