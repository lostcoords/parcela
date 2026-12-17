//! Exercise the dashboard job boundary with an executable, offline GitHub stub.
//! Only inspection succeeds. Every capture must stop before starting a VM.
use super::*;
use crate::state::private;
use std::{fs, os::unix::fs::PermissionsExt};

const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TREE: &str = "98cefaba7b20c65944e7982176a46a3cf638fd13";
const BLOB: &str = "8f1188e8bde9a1f689e8575eea578c4ed46e7f8e";
const OWNER: &str = "synthetic-dashboard-session";

struct Fixture {
    home: tempfile::TempDir,
    inbox: Inbox,
    config: Github,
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
    case "$*" in
      *ReviewCommit*) kind=commit ;;
      *ReviewBlobs*) kind=blobs ;;
      *) kind=metadata ;;
    esac ;;
  repos/acme/shop/pulls/9) kind=pull ;;
  repos/acme/shop/pulls/9/reviews\?per_page=100) kind=reviews ;;
  repos/acme/shop/git/trees/98cefaba7b20c65944e7982176a46a3cf638fd13\?recursive=1) kind=tree ;;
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
        };
        let this = Self {
            home,
            inbox: Inbox::default(),
            config,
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
                {"path":"index.html","mode":"100644","type":"blob","size":9,"sha":BLOB}
            ]}),
        );
        this.respond(
            "blobs",
            json!({"data":{"repository":{"databaseId":123,"nameWithOwner":"acme/shop",
                "b0":{"oid":BLOB,"text":"reviewed\n","isTruncated":false}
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

    fn request(&mut self, method: &str, route: &str, session: &str) -> (u16, Value) {
        let (code, _, body) = self
            .inbox
            .handle(method, route, session, self.config.clone());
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

    fn run(&mut self, route: &str) -> (u16, Value) {
        let (code, body) = self.request("POST", route, OWNER);
        assert_eq!(code, 202, "{body}");
        let job = format!("?job={}", body["job"].as_str().unwrap());
        assert_eq!(self.request("GET", &job, "other").0, 404);
        let start = Instant::now();
        loop {
            let result = self.request("GET", &job, OWNER);
            if result.0 != 202 {
                assert_eq!(self.request("GET", &job, OWNER).0, 404);
                return result;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn inspect(&mut self) -> String {
        let (code, proposal) = self.run(&format!("?inspect=9&head={HEAD}"));
        assert_eq!(code, 200, "{proposal}");
        assert_eq!(proposal["number"], 9);
        assert_eq!(proposal["head_sha"], HEAD);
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
