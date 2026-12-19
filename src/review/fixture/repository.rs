//! Git database JSON for the two exact revisions from the disposable KVM
//! fixture. Neither the base tree nor the out-of-scope sibling is readable.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;

pub(super) const APP: &[u8] = include_bytes!("../../../scripts/live/native-review-channel-app.py");
const AUTHOR: &str = "author Test <test@example.test> 1 +0000\ncommitter Test <test@example.test> 1 +0000\n\nfixture\n";
const EMPTY: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
type Id = [u8; 20];

pub(super) fn hex(id: &[u8]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct Database(BTreeMap<String, Value>);

impl Database {
    fn put(&mut self, kind: &str, body: &[u8], mut json: Value) -> Id {
        let mut hash = Sha1::new();
        hash.update(format!("{kind} {}\0", body.len()));
        hash.update(body);
        let id: Id = hash.finalize().into();
        json["sha"] = json!(hex(&id));
        self.0.insert(format!("{kind}s/{}", hex(&id)), json);
        id
    }

    fn blob(&mut self, bytes: &[u8]) -> Id {
        self.put(
            "blob",
            bytes,
            json!({
                "encoding":"base64","size":bytes.len(),"content":STANDARD.encode(bytes)
            }),
        )
    }

    fn tree(&mut self, entries: &[(&str, &str, Id)]) -> Id {
        let mut body = Vec::new();
        let mut tree = Vec::new();
        for (path, kind, id) in entries {
            let mode = if *kind == "tree" { "040000" } else { "100644" };
            body.extend_from_slice(format!("{} {path}\0", mode.trim_start_matches('0')).as_bytes());
            body.extend_from_slice(id);
            tree.push(json!({"path":path, "type":kind, "mode":mode, "sha":hex(id)}));
        }
        self.put("tree", &body, json!({"truncated":false,"tree":tree}))
    }

    fn commit(&mut self, tree: &str, parent: Option<&str>) -> String {
        let parents: Vec<_> = parent.iter().map(|id| json!({"sha":id})).collect();
        let parent = parent
            .map(|id| format!("parent {id}\n"))
            .unwrap_or_default();
        let body = format!("tree {tree}\n{parent}{AUTHOR}");
        let actor =
            json!({"name":"Test","email":"test@example.test","date":"1970-01-01T00:00:01Z"});
        hex(&self.put(
            "commit",
            body.as_bytes(),
            json!({
                "tree":{"sha":tree}, "parents":parents, "message":"fixture\n",
                "author":actor, "committer":actor, "verification":{"reason":"unsigned"}
            }),
        ))
    }
}

pub(super) struct Repository {
    pub base: String,
    pub heads: [String; 2],
    db: Database,
}

impl Repository {
    pub fn new() -> Self {
        let mut db = Database::default();
        let base = db.commit(EMPTY, None);
        let heads = [42, 43].map(|number| {
            let app = db.blob(&[format!("# synthetic pull {number}\n").as_bytes(), APP].concat());
            let seed = db.blob(&[0, 255, number]);
            let data = db.tree(&[("seed.bin", "blob", seed)]);
            let web = db.tree(&[("app.py", "blob", app), ("data", "tree", data)]);
            let root = db.tree(&[("sibling", "blob", [1; 20]), ("web", "tree", web)]);
            db.commit(&hex(&root), Some(&base))
        });
        Self { base, heads, db }
    }

    pub fn object(&self, path: &str) -> Option<&Value> {
        self.db.0.get(path)
    }
}
