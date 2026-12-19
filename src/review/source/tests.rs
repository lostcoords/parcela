use super::*;
use crate::review::{
    authority::{
        Access, Browser, Exchange, Observer, Policy as Reviewer, Pull, ReadLimit, Review,
        Revocation,
    },
    budget::{Approved, Budget, Phase},
};
use anyhow::Context;
use hyper::{
    HeaderMap,
    header::{COOKIE, ORIGIN},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs::Permissions,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    rc::Rc,
};
use tempfile::TempDir;

const BASE: &str = "97026a1404a580fe7d296d85271b5701e0ae3c50";
const HEAD: &str = "487b5b2da543c1218b32b011fbce39f6cddede1b";
const ROOT: &str = "39cdfea1b00b1f3b15739b20dc24daab00a29c19";
const SUB: &str = "541ee01b45c005dbf116b1cdb2925c25636e4c7c";
const TEXT: &str = "8f1188e8bde9a1f689e8575eea578c4ed46e7f8e";
const BINARY: &str = "6b6ee5bf46727db50885a72a9de0de358fd52c31";
const AUTHOR: &str = "author Test <test@example.test> 1 +0000\ncommitter Test <test@example.test> 1 +0000\n\nprivate commit metadata\n";
const KERNEL: &[u8] = b"private test kernel";
const INITRD: &[u8] = b"trusted offline launcher";
const BUNDLE: &[u8] =
    b"PARCELA1\n\0\0\0\x07\0\0\0\x09\0lib.txtreviewed\n\0\0\0\x07\0\0\0\x03\x01lib/run\xc3\0\xff";

fn entry(mode: &str, name: &str, id: &str) -> Vec<u8> {
    let mut bytes = format!("{mode} {name}\0").into_bytes();
    for i in (0..40).step_by(2) {
        bytes.push(u8::from_str_radix(&id[i..i + 2], 16).unwrap());
    }
    bytes
}

struct Synthetic {
    bodies: BTreeMap<String, Vec<u8>>,
    requested: Vec<String>,
    private: bool,
    repository: u64,
    interrupt: Option<Revocation>,
}

impl Synthetic {
    fn new() -> Self {
        let base = format!("tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n{AUTHOR}");
        let head = format!("tree {ROOT}\nparent {BASE}\n{AUTHOR}");
        Self {
            bodies: BTreeMap::from([
                (HEAD.into(), head.into_bytes()),
                (BASE.into(), base.into_bytes()),
                (
                    ROOT.into(),
                    [entry("100644", "lib.txt", TEXT), entry("40000", "lib", SUB)].concat(),
                ),
                (SUB.into(), entry("100755", "run", BINARY)),
                (TEXT.into(), b"reviewed\n".to_vec()),
                (BINARY.into(), vec![0xc3, 0, 0xff]),
            ]),
            requested: Vec::new(),
            private: true,
            repository: 19,
            interrupt: None,
        }
    }

    fn add(&mut self, kind: Kind, body: Vec<u8>) -> String {
        let id = git::oid(kind, &body);
        self.bodies.insert(id.clone(), body);
        id
    }
}

impl Objects for Synthetic {
    fn read(&mut self, request: Request<'_>) -> Result<Object<'_>> {
        assert_eq!(request.slug, "team/shop");
        assert_eq!(request.repository, 19);
        assert!(request.max_bytes <= 2 << 20);
        assert!(request.expires_at > crate::ingress::elapsed()?);
        self.requested.push(request.oid.into());
        if let Some(stop) = self.interrupt.take() {
            stop.revoke();
        }
        Ok(Object {
            private: self.private,
            repository: self.repository,
            body: self
                .bodies
                .get(request.oid)
                .context("sensitive provider details")?,
        })
    }
}

struct ReviewerClient {
    head: String,
    dismissed: Rc<Cell<bool>>,
}
impl GitHub for ReviewerClient {
    type User = ();
    fn exchange(&self, _: Exchange<'_>) -> Result<()> {
        Ok(())
    }
    fn access(
        &self,
        _: &(),
        slug: &str,
        _: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Access> {
        Ok(Access {
            actor: 7,
            permission_user: 7,
            role_name: "maintain".into(),
            repository: 19,
            slug: slug.into(),
            private: true,
            default_branch: "main".into(),
        })
    }
    fn pull(
        &self,
        _: &(),
        _: &str,
        number: u64,
        _: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Pull> {
        Ok(Pull {
            id: 101,
            number,
            author: 5,
            open: true,
            draft: false,
            head_repository: 19,
            base_repository: 19,
            base_branch: "main".into(),
            head: self.head.clone(),
            base: BASE.into(),
            complete: true,
            reviews: vec![Review {
                id: 18,
                actor: 7,
                state: if self.dismissed.get() {
                    "DISMISSED"
                } else {
                    "APPROVED"
                }
                .into(),
                commit: self.head.clone(),
            }],
        })
    }
}

fn config(root: &str) -> Value {
    json!({
        "version":1,"account":Uuid::from_u128(1),"repository":19,"slug":"team/shop",
        "scope":"offline-v1","root":root,"recipe":"shop-v1",
        "kernel":{"bytes":KERNEL.len(),"sha256":sha256(KERNEL)},
        "initrd":{"bytes":INITRD.len(),"sha256":sha256(INITRD)}
    })
}

fn headers(cookie: &str) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(COOKIE, cookie.split_once(';').unwrap().0.parse()?);
    headers.insert(ORIGIN, "https://review.example.org".parse()?);
    Ok(headers)
}

struct Fixture {
    _root: TempDir,
    budget: Budget,
    manifest: Manifest,
    authority: Authority<ReviewerClient>,
    dismissed: Rc<Cell<bool>>,
    logout: Revocation,
    launch: Launch,
    slot: Reservation,
    kernel: File,
    initrd: File,
    objects: Synthetic,
    peer: Uuid,
}

impl Fixture {
    fn new() -> Result<Self> {
        Self::with(".", HEAD, |_| {})
    }

    fn with(root: &str, head: &str, change: impl FnOnce(&mut Approved)) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        Budget::provision(dir.path())?;
        let budget = Budget::open(dir.path())?;
        let bytes = serde_json::to_vec(&config(root))?;
        let manifest = Manifest::verify(&bytes, &sha256(&bytes))?;
        let dismissed = Rc::new(Cell::new(false));
        let authority = Authority::new(
            Reviewer {
                control: "review.example.org".into(),
                client_id: "Iv1Fixture".into(),
                account: Uuid::from_u128(1),
                repository: 19,
                slug: "team/shop".into(),
                reviewers: [7].into(),
                authors: [5].into(),
            },
            ReviewerClient {
                head: head.into(),
                dismissed: dismissed.clone(),
            },
        )?;
        let peer = Uuid::new_v4();
        let start = authority.begin(peer)?;
        let state = start
            .destination
            .split_once("&state=")
            .unwrap()
            .1
            .split('&')
            .next()
            .unwrap();
        let login = authority.callback(
            Browser {
                peer,
                headers: &headers(&start.set_cookie)?,
            },
            &format!("https://review.example.org/github/callback?state={state}&code=Approved"),
        )?;
        let browser = Browser {
            peer,
            headers: &headers(&login.set_cookie)?,
        };
        let offer = authority.inspect(browser, 42, manifest.inputs())?;
        let (mut approved, launch) =
            authority.confirm(browser, offer.operation, true, manifest.inputs())?;
        change(&mut approved);
        let slot = budget.reserve(approved)?.context("missing slot")?;
        let mut kernel = tempfile::tempfile_in(dir.path())?;
        let mut initrd = tempfile::tempfile_in(dir.path())?;
        kernel.write_all(KERNEL)?;
        initrd.write_all(INITRD)?;
        Ok(Self {
            _root: dir,
            budget,
            manifest,
            authority,
            dismissed,
            logout: login.revocation,
            launch,
            slot,
            kernel,
            initrd,
            objects: Synthetic::new(),
            peer,
        })
    }

    fn stage(&mut self) -> Result<Prepared<'_>> {
        self.manifest.prepare(
            &mut self.launch,
            &mut self.slot,
            &self.kernel,
            &self.initrd,
            &mut self.objects,
        )
    }

    fn boot(&mut self) -> Result<Boot> {
        self.manifest
            .prepare(
                &mut self.launch,
                &mut self.slot,
                &self.kernel,
                &self.initrd,
                &mut self.objects,
            )?
            .before_boot(&self.authority, self.peer)?
            .start()
    }
}

fn verify_descriptor(mut file: &File, expected: &[u8]) -> Result<()> {
    let fd = file.as_raw_fd();
    // SAFETY: live file descriptor, inspection commands without argument.
    let (access, flags, seals) = unsafe {
        (
            libc::fcntl(fd, libc::F_GETFL),
            libc::fcntl(fd, libc::F_GETFD),
            libc::fcntl(fd, libc::F_GET_SEALS),
        )
    };
    assert_eq!(access & libc::O_ACCMODE, libc::O_RDONLY);
    assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
    assert!(seals >= 0);
    for required in [
        libc::F_SEAL_EXEC,
        libc::F_SEAL_GROW,
        libc::F_SEAL_SHRINK,
        libc::F_SEAL_WRITE,
        libc::F_SEAL_SEAL,
    ] {
        assert_ne!(seals & required, 0);
    }
    assert!(file.write_all(b"overwrite").is_err());
    assert!(file.set_len(0).is_err());
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    assert_eq!(bytes, expected);
    Ok(())
}

#[test]
fn exact_commits_trees_and_binary_files_produce_three_immutable_descriptors() -> Result<()> {
    let mut f = Fixture::new()?;
    let staged = f.manifest.prepare(
        &mut f.launch,
        &mut f.slot,
        &f.kernel,
        &f.initrd,
        &mut f.objects,
    )?;
    // Replace the original inputs after sealing. The handoff is independent.
    f.kernel.set_len(0)?;
    f.initrd.set_len(0)?;
    let authorized = staged.before_boot(&f.authority, f.peer)?;
    assert!(matches!(
        f.budget.pending()?.unwrap().phase,
        Phase::Reserved
    ));
    let boot = authorized.start()?;
    verify_descriptor(boot.kernel(), KERNEL)?;
    verify_descriptor(boot.initrd(), INITRD)?;
    verify_descriptor(boot.source(), BUNDLE)?;
    let files = records(BUNDLE, &boot.snapshot().sha256)?;
    assert_eq!(files[0].path, "lib.txt");
    assert!(!files[0].executable);
    assert_eq!(files[1].path, "lib/run");
    assert!(files[1].executable);
    assert_eq!(files[1].bytes, b"\xc3\0\xff");
    let snapshot = boot.snapshot();
    assert_eq!(snapshot.run, f.launch.run());
    assert_eq!((snapshot.files, snapshot.bytes), (2, BUNDLE.len()));
    assert_eq!(
        snapshot.sha256,
        "122feb01cc056c00e59ab0696645274eb5874f54a2535770bbc589f6dc128ea9"
    );
    assert_eq!(snapshot.tree, ROOT);
    assert_eq!(snapshot.scope, f.manifest.inputs().scope);
    assert_eq!(snapshot.root, f.manifest.root());
    assert_eq!(snapshot.recipe, f.manifest.recipe());
    assert_eq!(f.objects.requested, [BASE, HEAD, ROOT, SUB, TEXT, BINARY]);
    assert!(matches!(
        f.budget.pending()?.unwrap().phase,
        Phase::Starting
    ));
    assert!(f.launch.boot_remaining().is_some() && !f.launch.live());
    assert!(f.stage().is_err());
    Ok(())
}

#[test]
fn an_explicit_subtree_never_reads_sibling_blobs_or_base_history() -> Result<()> {
    let mut f = Fixture::with("lib", HEAD, |_| {})?;
    let boot = f.boot()?;
    verify_descriptor(
        boot.source(),
        b"PARCELA1\n\0\0\0\x03\0\0\0\x03\x01run\xc3\0\xff",
    )?;
    assert_eq!(boot.snapshot().tree, SUB);
    assert_eq!(f.objects.requested, [BASE, HEAD, ROOT, SUB, BINARY]);
    Ok(())
}

mod github;
mod rejection;
