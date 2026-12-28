//! What the engine expects of every writable format.

use babydeer_core::testing::Conformance;

#[test]
fn egg_conforms() {
    let handler = babydeer_egg::handlers().remove(0);
    Conformance::new(handler, "egg").all(1200);
}
