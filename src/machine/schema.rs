//! Keep the candidate schemas local until cutover. The released file format
//! and the published editor URL continue to belong to the released parser.
use std::{fs, path::Path};

pub(crate) fn check(name: &str, mut schema: serde_json::Value) {
    schema["$id"] = format!("urn:parcela:{name}").into();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("specs/schema");
    let path = dir.join(format!("{name}.json"));
    let text = serde_json::to_string_pretty(&schema).unwrap() + "\n";
    if std::env::var_os("PARCELA_UPDATE_SCHEMA").is_some() {
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, &text).unwrap();
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap_or_default(),
        text,
        "regenerate {} using the instructions in specs/schema/README.md",
        path.display()
    );
}
