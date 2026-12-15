use std::collections::BTreeMap;

use toml::Value;

#[test]
fn dependency_review_covers_every_direct_dependency() {
    let manifest: Value = toml::from_str(include_str!("../Cargo.toml")).unwrap();
    let review: &str = include_str!("../docs/dependency-review.md");
    let mut dependencies = BTreeMap::new();
    for section in ["dependencies", "dev-dependencies"] {
        if let Some(Value::Table(entries)) = manifest.get(section) {
            for name in entries.keys() {
                dependencies.insert(name, section);
            }
        }
    }

    assert!(!dependencies.is_empty());
    for (name, section) in dependencies {
        assert!(
            review
                .lines()
                .any(|line| line.starts_with(&format!("| `{name}` |"))),
            "dependency `{name}` from `{section}` is missing from dependency-review.md"
        );
    }
}
