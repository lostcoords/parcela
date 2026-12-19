//! Two synthetic PRs against the same private fixture. The broker contains
//! these literals. Neither guest image embeds an application file.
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
}

pub fn manifest(fault: Fault) -> Result<Manifest> {
    let (name, pin) = match fault {
        Fault::None => ("manifest.json", "PARCELA_TEST_REVIEW_HASH"),
        Fault::Open => ("unsolicited-open-v1.json", "PARCELA_TEST_OPEN_HASH"),
        Fault::Digest => ("wrong-digest-v1.json", "PARCELA_TEST_DIGEST_HASH"),
    };
    let mut data = Vec::new();
    open(name)?.take(8193).read_to_end(&mut data)?;
    let result = Manifest::verify(&data, &env::var(pin)?)?;
    ensure!(
        result.root() == "web"
            && match fault {
                Fault::None => matches!(result.recipe(), RECIPE | "slow-preface-v1"),
                Fault::Open => result.recipe() == "unsolicited-open-v1",
                Fault::Digest => result.recipe() == "wrong-digest-v1",
            },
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
        ensure!(matches!(pull, 42 | 43), "wrong fixture revision");
        let mut bodies = BTreeMap::new();
        let mut object = |kind: &str, body: Vec<u8>| {
            let mut hash = Sha1::new();
            hash.update(format!("{kind} {}\0", body.len()));
            hash.update(&body);
            let id: [u8; 20] = hash.finalize().into();
            bodies.insert(hex(&id), body);
            id
        };
        let code = [format!("# synthetic pull {pull}\n").as_bytes(), APP].concat();
        let digest = hex(&Sha256::digest(&code));
        let app = object("blob", code);
        let seed = object("blob", vec![0, 255, pull as u8]);
        let data = object("tree", [b"100644 seed.bin\0".as_slice(), &seed].concat());
        let web = object(
            "tree",
            [b"100644 app.py\0".as_slice(), &app, b"40000 data\0", &data].concat(),
        );
        // The sibling's blob and base tree are deliberately unavailable.
        let root = object(
            "tree",
            [
                b"100644 sibling\0".as_slice(),
                &[1; 20],
                b"40000 web\0",
                &web,
            ]
            .concat(),
        );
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
