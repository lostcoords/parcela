//! Exercise the dashboard job boundary with an executable, offline GitHub stub.
//! Only the opt-in KVM test may pass admission and launch a guest.
use super::*;
use crate::state::private;
use std::{fs, os::unix::fs::PermissionsExt};

const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
// The guest smoke test's files, with Git object IDs computed independently.
const INDEX: &str = "<body><input style=\"opacity:0\"><script>document.body.style.background='rgb(20,100,150)';document.onclick=()=>{document.querySelector('input').focus();document.body.style.background='red'};document.oninput=()=>document.body.style.background='blue'</script></body>";
const MANIFEST: &str = "version: 1\nproject: review\nservices:\n  web:\n    http: {healthcheck: /}\n    command: caddy file-server --root . --listen 127.0.0.1:$PORT\n";
const TREE: &str = "73edd7e8e7edb34d36c8b076756cc241a661faee";
const INDEX_ID: &str = "01bf610198bf61e2e15fc7c7e1f4c9c64b1c6815";
const MANIFEST_ID: &str = "6c5b7185ad8a9c5aa957ec92de661dcb53d3c974";
const OWNER: &str = "synthetic-dashboard-session";

struct Fixture {
    home: tempfile::TempDir,
    inbox: Inbox,
    config: Github,
    on_disk: bool,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let dir = home.path();
        let image = dir.join("image");
        private::directory(&image).unwrap();
        for name in ["kernel", "initrd"] {
            let path = image.join(name);
            private::write_bytes(&path, name.as_bytes()).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
        }

        let token = dir.join("token");
        private::write_bytes(&token, b"github_pat_offline_fixture\n").unwrap();
        let cli = dir.join("gh");
        private::write_executable(
            &cli,
            br#"#!/bin/sh
set -eu
test "$PWD" = /
test "$1 $2 $3" = 'api --hostname github.com'
test "$GH_TOKEN" = github_pat_offline_fixture
case "$4" in
  graphql)
    test "$5 $6 $7 $8 $9" = '-f owner=acme -f repo=shop -f'
    case "${10}" in
      *ReviewCommit*bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb*) kind=commit ;;
      *ReviewBlobs*01bf610198bf61e2e15fc7c7e1f4c9c64b1c6815*6c5b7185ad8a9c5aa957ec92de661dcb53d3c974*) kind=blobs ;;
      *viewer*pullRequests*) kind=metadata ;;
      *) exit 66 ;;
    esac ;;
  repos/acme/shop/pulls/9) kind=pull ;;
  repos/acme/shop/pulls/9/reviews\?per_page=100) kind=reviews ;;
  repos/acme/shop/git/trees/73edd7e8e7edb34d36c8b076756cc241a661faee\?recursive=1) kind=tree ;;
  *) exit 66 ;;
esac
dir=${0%/*}
echo "$kind" >> "$dir/calls"
cat "$dir/$kind.json"
"#,
        )
        .unwrap();

        let config = Github {
            repository: Some("acme/shop#123".into()),
            reviewers: vec![45.try_into().unwrap()],
            preview_authors: vec![765.try_into().unwrap()],
            cli: Some(cli),
            token_file: Some(token),
            review_image: Some(image),
            checks_file: None,
        };
        let this = Self {
            home,
            inbox: Inbox::default(),
            config,
            on_disk: false,
        };
        this.respond("metadata",json!({"data":{
            "viewer":{"databaseId":45},
            "repository":{"databaseId":123,"nameWithOwner":"acme/shop","viewerPermission":"MAINTAIN",
                "defaultBranchRef":{"name":"main"},
                "pullRequests":{"nodes":[{
                    "number":9,"title":"Preview","author":{"login":"dev","databaseId":765},"isDraft":false,
                    "baseRefName":"main","baseRefOid":BASE,"headRefOid":HEAD,
                    "headRepository":{"databaseId":123}
                }]}
            }
        }}));
        this.pull(HEAD, 765);
        this.review("APPROVED");
        this.respond(
            "commit",
            json!({"data":{"repository":{"databaseId":123,"nameWithOwner":"acme/shop",
                "head":{"oid":HEAD,"tree":{"oid":TREE}}
            }}}),
        );
        this.respond(
            "tree",
            json!({"sha":TREE,"truncated":false,"tree":[
                {"path":"index.html","mode":"100644","type":"blob","size":INDEX.len(),"sha":INDEX_ID},
                {"path":"parcela.yaml","mode":"100644","type":"blob","size":MANIFEST.len(),"sha":MANIFEST_ID}
            ]}),
        );
        this.respond(
            "blobs",
            json!({"data":{"repository":{"databaseId":123,"nameWithOwner":"acme/shop",
                "b0":{"oid":INDEX_ID,"text":INDEX,"isTruncated":false},
                "b1":{"oid":MANIFEST_ID,"text":MANIFEST,"isTruncated":false}
            }}}),
        );
        this
    }

    fn respond(&self, kind: &str, value: Value) {
        private::write_json(&self.home.path().join(format!("{kind}.json")), &value).unwrap();
    }

    fn pull(&self, head: &str, author: u64) {
        self.respond(
            "pull",
            json!({"id":9001,"number":9,"state":"open","draft":false,
                "user":{"id":author},"base":{"repo":{"id":123},"ref":"main","sha":BASE},
                "head":{"repo":{"id":123},"sha":head}
            }),
        );
    }

    fn review(&self, state: &str) {
        self.respond(
            "reviews",
            json!([{"id":81,"user":{"id":45},"state":state,"commit_id":HEAD}]),
        );
    }

    fn exchange(&mut self, method: &str, route: &str, session: &str) -> Reply {
        if self.on_disk {
            self.inbox.respond(method, route, session, None)
        } else {
            self.inbox
                .handle(method, route, session, self.config.clone())
        }
    }

    fn decode(&self, (code, _, body): Reply) -> (u16, Value) {
        let text = std::str::from_utf8(&body).unwrap();
        for hidden in [
            "github_pat_",
            "PARCELA1",
            self.home.path().to_str().unwrap(),
        ] {
            assert!(!text.contains(hidden));
        }
        (code, serde_json::from_slice(&body).unwrap())
    }

    fn request(&mut self, method: &str, route: &str, session: &str) -> (u16, Value) {
        let reply = self.exchange(method, route, session);
        self.decode(reply)
    }

    fn run(&mut self, route: &str) -> (u16, Value) {
        let reply = self.run_job(route);
        self.decode(reply)
    }

    fn run_job(&mut self, route: &str) -> Reply {
        let (code, body) = self.request("POST", route, OWNER);
        assert_eq!(code, 202, "{body}");
        let job = format!("?job={}", body["job"].as_str().unwrap());
        assert_eq!(self.request("GET", &job, "other").0, 404);
        let start = Instant::now();
        loop {
            let result = self.exchange("GET", &job, OWNER);
            if result.0 != 202 {
                assert_eq!(self.request("GET", &job, OWNER).0, 404);
                return result;
            }
            let timeout = if self.on_disk { 180 } else { 10 };
            assert!(start.elapsed() < Duration::from_secs(timeout));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn inspect(&mut self) -> String {
        let (code, proposal) = self.run(&format!("?inspect=9&head={HEAD}"));
        assert_eq!(code, 200, "{proposal}");
        assert_eq!(proposal["number"], 9);
        assert_eq!(proposal["head_sha"], HEAD);
        assert_eq!(proposal["tree"], TREE);
        assert_eq!(proposal["files"], 2);
        let calls = fs::read_to_string(self.home.path().join("calls")).unwrap();
        for kind in ["metadata", "pull", "reviews", "commit", "tree", "blobs"] {
            assert!(
                calls.lines().any(|call| call == kind),
                "missing {kind}: {calls}"
            );
        }
        format!("?capture={}", proposal["ticket"].as_str().unwrap())
    }
}

#[test]
fn only_the_reviewing_session_can_use_a_ticket_and_a_push_invalidates_it() {
    let mut f = Fixture::new();
    let capture = f.inspect();
    fs::write(f.home.path().join("calls"), "").unwrap();
    f.pull(&"c".repeat(40), 765);
    assert!(matches!(
        f.request("POST", &capture, "other").0,
        403 | 404 | 409
    ));
    assert_eq!(f.run(&capture).0, 409);
    let calls = fs::read_to_string(f.home.path().join("calls")).unwrap();
    assert!(calls.lines().any(|kind| kind == "pull"));
    f.pull(HEAD, 765);
    assert!(matches!(
        f.request("POST", &capture, OWNER).0,
        403 | 404 | 409
    ));
}

#[test]
fn a_dismissed_approval_fails_on_capture_and_cannot_be_replayed() {
    let mut f = Fixture::new();
    let capture = f.inspect();
    fs::write(f.home.path().join("calls"), "").unwrap();
    f.review("DISMISSED");
    assert_eq!(f.run(&capture).0, 409);
    let calls = fs::read_to_string(f.home.path().join("calls")).unwrap();
    assert!(calls.lines().any(|call| call == "reviews"));
    f.review("APPROVED");
    assert!(matches!(
        f.request("POST", &capture, OWNER).0,
        403 | 404 | 409
    ));
}

#[test]
fn disallowed_source_never_fetches_a_tree() {
    let mut f = Fixture::new();
    f.pull(HEAD, 999);
    let (code, reply) = f.run(&format!("?inspect=9&head={HEAD}"));
    assert_eq!(code, 409);
    assert!(reply.get("ticket").is_none());
    let calls = fs::read_to_string(f.home.path().join("calls")).unwrap();
    assert!(
        !calls
            .lines()
            .any(|call| matches!(call, "commit" | "tree" | "blobs"))
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[ignore = "requires PARCELA_TEST_REVIEW_IMAGE and offline KVM"]
fn approved_guest_screenshot() {
    use std::{env, os::unix::fs::OpenOptionsExt};
    let image = env::var_os("PARCELA_TEST_REVIEW_IMAGE")
        .filter(|value| !value.is_empty())
        .expect("set PARCELA_TEST_REVIEW_IMAGE to the offline image directory");

    // The capture worker reopens host policy before and after QEMU. Scope that
    // policy to one subprocess so concurrent tests and login settings are untouched.
    const CHILD: &str = "PARCELA_TEST_ADMISSION_CHILD";
    if env::var_os(CHILD).is_none() {
        let sandbox = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let dir = sandbox.path().canonicalize().unwrap();
        let policy = dir.join("config.yaml");
        let module = module_path!().split_once("::").unwrap().1;
        let mut child = Command::new(env::current_exe().unwrap());
        child
            .args(["--exact", "--ignored", "--nocapture"])
            .arg(format!("{module}::approved_guest_screenshot"))
            .current_dir(&dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &dir)
            .env("TMPDIR", &dir)
            .env("PARCELA_CONFIG", &policy)
            .env("PARCELA_NO_TRUST", "1")
            .env(
                "PARCELA_TEST_REVIEW_IMAGE",
                std::path::absolute(image).unwrap(),
            )
            .env(CHILD, "1");
        if let Some(tools) = env::var_os("PARCELA_TEST_QEMU_USR") {
            child.env("PARCELA_TEST_QEMU_USR", std::path::absolute(tools).unwrap());
        }
        assert!(child.status().unwrap().success());
        assert!(policy.is_file(), "child test did not run");
        return;
    }

    let dir = env::current_dir().unwrap();
    private::existing_directory(&dir).unwrap();
    let policy = dir.join("config.yaml");
    assert_eq!(crate::state::host::path().unwrap(), policy);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&policy)
        .unwrap();
    let mut f = Fixture::new();
    f.config.review_image = Some(image.into());
    private::write_json(&policy, &json!({"github":f.config})).unwrap();
    assert_eq!(Host::current().unwrap().github, f.config);
    f.on_disk = true;

    let capture = f.inspect();
    let (code, mime, bytes) = f.run_job(&capture);
    assert_eq!(code, 200, "{}", String::from_utf8_lossy(&bytes));
    assert_eq!(mime, "application/octet-stream");
    assert_eq!(bytes.len(), guest::FRAME);
    assert!(
        bytes
            .chunks_exact(4)
            .all(|pixel| pixel == [20, 100, 150, 255])
    );
    let launch = f.inspect().replace("capture=", "interact=");
    let (status, data) = f.request("POST", &launch, OWNER);
    assert_eq!(status, 202);
    let id = data["job"].as_str().unwrap();
    assert_eq!(f.request("POST", &format!("?stop={id}"), "other").0, 404);
    let mut job = id.to_owned();
    for (step, pixel) in [[20, 100, 150, 255], [255, 0, 0, 255], [0, 0, 255, 255]]
        .into_iter()
        .enumerate()
    {
        let uri = format!("?job={job}");
        assert_eq!(f.request("GET", &uri, "other").0, 404);
        let start = Instant::now();
        loop {
            let (status, _, bytes) = f.exchange("GET", &uri, OWNER);
            if status != 202 {
                assert_eq!(
                    status,
                    200,
                    "{}",
                    String::from_utf8_lossy(&bytes[..bytes.len().min(200)])
                );
                assert_eq!(bytes.len(), guest::FRAME);
                assert_eq!(&bytes[1000000..1000004], pixel.as_slice());
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(100));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(f.request("GET", &uri, OWNER).0, 404);
        if step == 2 {
            f.review("DISMISSED");
        }
        let action = format!("?input={id}&seq={}", step + 1);
        let input = Some(["1,500,320", "4,65,0", "0,0,0"][step]);
        assert_eq!(f.inbox.respond("POST", &action, "other", input).0, 404);
        let (status, _, data) = f.inbox.respond("POST", &action, OWNER, input);
        assert_eq!(status, 202);
        job = serde_json::from_slice::<Value>(&data).unwrap()["job"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(f.inbox.respond("POST", &action, OWNER, input).0, 409);
    }
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let (code, _, _) = f.exchange("GET", &format!("?job={job}"), OWNER);
        if code != 202 {
            assert_eq!(code, 409);
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn expired_cancelled_and_reconfigured_tickets_cannot_boot() {
    let mut f = Fixture::new();
    let ticket = f.inspect();
    f.inbox.ticket.as_mut().unwrap().wall -= Duration::from_secs(61);
    assert_eq!(f.request("POST", &ticket, OWNER).0, 404);
    assert!(f.inbox.ticket.is_none());
    let ticket = f.inspect();
    let cancel = ticket.replace("capture=", "cancel=");
    assert_eq!(f.request("POST", &cancel, "other").0, 404);
    assert_eq!(f.request("POST", &cancel, OWNER).0, 200);
    assert_eq!(f.request("POST", &ticket, OWNER).0, 404);
    let ticket = f.inspect();
    f.config.preview_authors.clear();
    assert_eq!(f.request("POST", &ticket, OWNER).0, 404);
    assert!(f.inbox.ticket.is_none());
}

#[test]
fn approved_image_cannot_be_replaced() {
    let mut f = Fixture::new();
    let ticket = f.inspect();
    let image = f.config.review_image.as_ref().unwrap().join("initrd");
    fs::remove_file(&image).unwrap();
    private::write_bytes(&image, b"changed").unwrap();
    let (code, body) = f.run(&ticket);
    assert_eq!(code, 409);
    assert!(body["error"].as_str().unwrap().contains("image changed"));
}

#[test]
fn superseded_or_truncated_reviews_do_not_grant_execution() {
    let mut f = Fixture::new();
    let approval = json!({"id":81,"user":{"id":45},"state":"APPROVED","commit_id":HEAD});
    let stale = json!({"id":82,"user":{"id":45},"state":"APPROVED","commit_id":BASE});
    for reviews in [vec![approval.clone(), stale], vec![approval; 100]] {
        f.respond("reviews", json!(reviews));
        assert_eq!(f.run(&format!("?inspect=9&head={HEAD}")).0, 409);
        assert!(f.inbox.ticket.is_none());
    }
}
