//! What the engine expects of every writable format.

use babydeer_core::testing::Conformance;

#[test]
fn sevenzip_conforms() {
    let handler = babydeer_7z::handlers().remove(0);
    Conformance::new(handler, "7z").all(60);
}
