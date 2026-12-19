//! Synthetic PRs against the same private fixture. Only the broker contains
//! these literals. The guest image embeds no application files.
use anyhow::{Result, ensure};
use parcela::review::source::{Manifest, Object, Objects, Request};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
};

pub const SLUG: &str = "acme/shop";
pub const RECIPE: &str = "python-http-v1";
pub const INDEX: &[u8] = include_bytes!("../../tests/fixtures/hmr/review/site/index.html");
pub const MODULE: &[u8] = include_bytes!("../../tests/fixtures/hmr/review/site/assets/app.mjs");
pub const STYLE: &[u8] = include_bytes!("../../tests/fixtures/hmr/review/site/assets/theme.css");
pub const ICON: &[u8] = include_bytes!("../../tests/fixtures/hmr/review/site/assets/cards/tag.svg");
const VITE_INDEX: &[u8] = include_bytes!("../../tests/fixtures/hmr/review/index.html");
const VITE_MODULE: &[u8] = include_bytes!("../../tests/fixtures/hmr/review/main.js");
const APP: &[u8] = include_bytes!("../../scripts/live/native-review-channel-app.py");
const AUTHOR: &str = "author Test <test@example.test> 1 +0000\ncommitter Test <test@example.test> 1 +0000\n\nfixture\n";

pub fn open(name: &str) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(name)?;
    ensure!(file.metadata()?.is_file(), "invalid fixture input");
    Ok(file)
}

pub enum Fault {
    None,
    Open,
    Digest,
    StaticSite,
    MissingIndex,
}

pub fn manifest(fault: Fault) -> Result<Manifest> {
    let (root, recipe, pin) = match fault {
        Fault::None => ("web", RECIPE, "PARCELA_TEST_REVIEW_HASH"),
        Fault::Open => ("web", "unsolicited-open-v1", "PARCELA_TEST_OPEN_HASH"),
        Fault::Digest => ("web", "wrong-digest-v1", "PARCELA_TEST_DIGEST_HASH"),
        Fault::StaticSite => ("preview", "static-site-v1", "PARCELA_TEST_INDEX_HASH"),
        Fault::MissingIndex => ("preview", "missing-index-v1", "PARCELA_TEST_MISSING_HASH"),
    };
    let name = match fault {
        Fault::None => "manifest.json".into(),
        _ => format!("{recipe}.json"),
    };
    let mut data = Vec::new();
    open(&name)?.take(8193).read_to_end(&mut data)?;
    let result = Manifest::verify(&data, &env::var(pin)?)?;
    let actual = (result.root(), result.recipe());
    ensure!(
        actual == (root, recipe)
            || (matches!(fault, Fault::None)
                && matches!(
                    actual,
                    ("web", "slow-preface-v1" | "vite-hmr-v1") | ("preview", "static-site-v1")
                )),
        "wrong offline recipe"
    );
    Ok(result)
}

fn hex(input: &[u8]) -> String {
    input.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Source {
    pub pull: u64,
    pub head: String,
    pub base: String,
    pub code: String,
    bodies: BTreeMap<String, Vec<u8>>,
}

impl Source {
    pub fn new(pull: u64) -> Result<Self> {
        let mut bodies = BTreeMap::new();
        let mut object = |kind: &str, body: Vec<u8>| {
            let mut hash = Sha1::new();
            hash.update(format!("{kind} {}\0", body.len()));
            hash.update(&body);
            let id: [u8; 20] = hash.finalize().into();
            bodies.insert(hex(&id), body);
            id
        };
        let code = match pull {
            42 | 43 => [format!("# synthetic pull {pull}\n").as_bytes(), APP].concat(),
            44 => INDEX.to_vec(),
            45 => b"No index here.\n".to_vec(),
            46 => VITE_MODULE.to_vec(),
            _ => anyhow::bail!("wrong fixture revision"),
        };
        let digest = hex(&Sha256::digest(&code));
        let app = object("blob", code);
        let root = if matches!(pull, 42 | 43) {
            let seed = object("blob", vec![0, 255, pull as u8]);
            let data = object("tree", [b"100644 seed.bin\0".as_slice(), &seed].concat());
            let web = object(
                "tree",
                [b"100644 app.py\0".as_slice(), &app, b"40000 data\0", &data].concat(),
            );
            // The sibling's blob and base tree are deliberately unavailable.
            object(
                "tree",
                [
                    b"100644 sibling\0".as_slice(),
                    &[1; 20],
                    b"40000 web\0",
                    &web,
                ]
                .concat(),
            )
        } else if pull == 46 {
            let index = object("blob", VITE_INDEX.to_vec());
            let web = object(
                "tree",
                [
                    b"100644 index.html\0".as_slice(),
                    &index,
                    b"100644 main.js\0",
                    &app,
                ]
                .concat(),
            );
            object("tree", [b"40000 web\0".as_slice(), &web].concat())
        } else {
            let preview = if pull == 44 {
                let module = object("blob", MODULE.to_vec());
                let style = object("blob", STYLE.to_vec());
                let icon = object("blob", ICON.to_vec());
                let cards = object("tree", [b"100644 tag.svg\0".as_slice(), &icon].concat());
                let assets = object(
                    "tree",
                    [
                        b"100644 app.mjs\0".as_slice(),
                        &module,
                        b"40000 cards\0",
                        &cards,
                        b"100644 theme.css\0",
                        &style,
                    ]
                    .concat(),
                );
                object(
                    "tree",
                    [
                        b"40000 assets\0".as_slice(),
                        &assets,
                        b"100644 index.html\0",
                        &app,
                    ]
                    .concat(),
                )
            } else {
                object("tree", [b"100644 readme.txt\0".as_slice(), &app].concat())
            };
            object("tree", [b"40000 preview\0".as_slice(), &preview].concat())
        };
        let base = hex(&object(
            "commit",
            format!("tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n{AUTHOR}").into_bytes(),
        ));
        let head = hex(&object(
            "commit",
            format!("tree {}\nparent {base}\n{AUTHOR}", hex(&root)).into_bytes(),
        ));
        Ok(Self {
            pull,
            head,
            base,
            code: digest,
            bodies,
        })
    }
}

impl Objects for Source {
    fn read(&mut self, request: Request<'_>) -> Result<Object<'_>> {
        ensure!(
            request.repository == 1 && request.slug == SLUG,
            "invalid fixture read"
        );
        let body = self
            .bodies
            .get(request.oid)
            .ok_or_else(|| anyhow::anyhow!("unapproved fixture read"))?;
        ensure!(body.len() <= request.max_bytes, "fixture object too large");
        Ok(Object {
            repository: 1,
            private: true,
            body,
        })
    }
}
