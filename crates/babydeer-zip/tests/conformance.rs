//! What the engine expects of every writable format.

use babydeer_core::testing::Conformance;

fn suite(format: &str) -> Conformance {
    Conformance::new(babydeer_zip::handlers().remove(0), format)
}

#[test]
fn zip_conforms() {
    suite("zip").all(300);
}

#[test]
fn zipx_conforms() {
    suite("zipx").all(300);
}

/// They differ from ZIP only in their names.
#[test]
fn relatives_of_zip_can_be_edited() {
    for format in ["jar", "cbz", "zip-based"] {
        suite(format).editing();
    }
}
