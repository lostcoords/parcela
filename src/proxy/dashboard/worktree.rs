//! A private dashboard review followed by one explicit creation. Directory and revision
//! always come from the selected registration and host settings, never the browser.
use super::auth;
use crate::{
    project::{checkout, config},
    state::registry::{Registry, Workspace},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
    thread::{Builder, JoinHandle},
};
use uuid::Uuid;

type Reply = (u16, &'static str, Vec<u8>);
type Outcome = Result<Value, (u16, &'static str)>;

fn reply(result: Outcome) -> Reply {
    match result {
        Ok(data) => (200, "application/json", data.to_string().into_bytes()),
        Err((code, message)) => (code, "text/plain", message.as_bytes().to_vec()),
    }
}

/// One job bounds concurrent VCS work. Even review runs off the dashboard thread
/// because a repository or configured worktree directory may be on a slow volume.
#[derive(Default)]
pub(super) struct Jobs(Option<(String, JoinHandle<Outcome>)>);

impl Jobs {
    pub(super) fn respond(
        &mut self,
        method: &str,
        route: &str,
        session: &str,
        state: &Path,
    ) -> Reply {
        let unavailable = (500, "Could not complete the worktree request.");
        if method == "GET"
            && let Some((id, branch)) = route.split_once("?compare=")
        {
            let Ok(branch) = crate::proxy::opens::decode(branch) else {
                return reply(Err((400, "Invalid branch encoding.")));
            };
            if Uuid::parse_str(id).is_err() || branch.is_empty() || branch.len() > 1024 {
                return reply(Err((400, "Select a registered Git branch.")));
            }
            let state = state.to_owned();
            let id = id.to_owned();
            return self.start(move || {
                let (_, workspace) = registered(&state, &id)?;
                let repository = crate::project::github::comparison(&workspace.source, &branch)
                    .map_err(|message| (409, message))?;
                Ok(json!({"repository": repository}))
            });
        }
        let (route, branch) = match route.split_once('?') {
            None => (route, None),
            Some((route, query)) => {
                let Some((mode @ ("new" | "existing"), value)) = query.split_once('=') else {
                    return reply(Err((400, "Invalid branch selection.")));
                };
                let Ok(value) = crate::proxy::opens::decode(value) else {
                    return reply(Err((400, "Invalid branch encoding.")));
                };
                if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
                    return reply(Err((400, "Enter a valid local branch name.")));
                }
                (route, Some((mode == "new", value)))
            }
        };
        let parts: Vec<_> = route.split('/').collect();
        let (id, name, confirmation) = match (method, parts.as_slice()) {
            ("GET", [job]) => {
                if let Some((key, worker)) = &self.0
                    && job == key
                {
                    if !worker.is_finished() {
                        return pending(key);
                    }
                    let (_, worker) = self.0.take().unwrap();
                    return reply(worker.join().unwrap_or(Err(unavailable)));
                }
                return reply(Err((
                    404,
                    "Request expired. Check the dashboard before retrying.",
                )));
            }
            ("GET", [id, name]) => (*id, *name, None),
            ("POST", [id, name, confirmation]) => (*id, *name, Some(confirmation.to_string())),
            _ => return reply(Err((400, "Invalid worktree request."))),
        };
        if Uuid::parse_str(id).is_err() || config::dns_label(name).is_err() {
            return reply(Err((
                400,
                "Select a registered environment and use a lowercase name with letters, digits or internal hyphens.",
            )));
        }
        let state = state.to_owned();
        let (id, name, session) = (id.to_owned(), name.to_owned(), session.to_owned());
        self.start(move || {
            review_or_create(
                &state,
                &id,
                &name,
                &session,
                confirmation.as_deref(),
                branch,
            )
        })
    }

    fn start(&mut self, action: impl FnOnce() -> Outcome + Send + 'static) -> Reply {
        if self
            .0
            .as_ref()
            .is_some_and(|(_, worker)| !worker.is_finished())
        {
            return reply(Err((409, "Another worktree request is in progress.")));
        }
        let job = Uuid::new_v4().to_string();
        let Ok(worker) = Builder::new().name("parcela-worktree".into()).spawn(action) else {
            return reply(Err((500, "Could not start the worktree request.")));
        };
        let result = pending(&job);
        self.0 = Some((job, worker));
        result
    }
}

fn pending(job: &str) -> Reply {
    (
        202,
        "application/json",
        json!({"job":job}).to_string().into_bytes(),
    )
}

fn registered(state: &Path, id: &str) -> Result<(Vec<Workspace>, Workspace), (u16, &'static str)> {
    let missing = (
        404,
        "Select a registered environment in a Git or jj repository.",
    );
    let registry = Registry::open(state, false).ok().flatten().ok_or(missing)?;
    let registrations = registry.list(None).map_err(|_| missing)?;
    let selected = registrations
        .iter()
        .find(|w| w.id == id)
        .cloned()
        .ok_or(missing)?;
    registry
        .check_source(&selected)
        .map_err(|_| (409, "The original checkout is missing or has moved."))?;
    Ok((registrations, selected))
}

fn review_or_create(
    state: &Path,
    id: &str,
    name: &str,
    session: &str,
    confirmation: Option<&str>,
    branch: Option<(bool, String)>,
) -> Outcome {
    let missing = (
        404,
        "Select a registered environment in a Git or jj repository.",
    );
    let (registrations, selected) = registered(state, id)?;
    if registrations
        .iter()
        .any(|w| w.project_id == selected.project_id && w.label == name)
    {
        return Err((409, "An environment already has this name."));
    }
    let source = &selected.source;
    let manifest = config::Manifest::load(&source.join("parcela.yaml")).map_err(|_| missing)?;
    if manifest.project.id != selected.project_id {
        return Err((409, "The source project has changed."));
    }
    manifest
        .hostname(false, name)
        .map_err(|_| (400, "Choose a shorter name for this project."))?;
    let destination = checkout::default_destination(source, name).map_err(|_| missing)?;
    let revision = checkout::default_revision(source).map_err(|_| missing)?;
    if !destination
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err((
            409,
            "The destination already exists or cannot be inspected.",
        ));
    }
    let mut plan = json!({"environment":id,"source":source,"name":name,"destination":destination,"revision":revision});
    let mut options = vec!["--revision", revision];
    let commit;
    if let Some((new, branch)) = &branch {
        commit = checkout::review_branch(source, branch, *new).map_err(|message| (400, message))?;
        plan["mode"] = json!(if *new { "new" } else { "existing" });
        plan["branch"] = json!(branch);
        plan["revision"] = json!(commit);
        options = if *new {
            vec!["--new-branch", branch, "--revision", &commit]
        } else {
            vec!["--branch", branch]
        };
    }
    let key = auth::file_key(session, &format!("worktree:{plan}"));
    let Some(confirmation) = confirmation else {
        plan["confirmation"] = key.into();
        return Ok(plan);
    };
    if key != confirmation {
        return Err((409, "Review the current worktree details again."));
    }

    // Use the CLI's checkout and registration checks. VCS diagnostics can contain
    // credentials or private file contents, so they never enter a browser response.
    let failed = (
        500,
        "Creation failed. Check the destination for a partial checkout before retrying.",
    );
    let result = Command::new(super::executable().ok_or(failed)?)
        .arg("--state-dir")
        .arg(state)
        .args(["--workspace", id, "create", name])
        .args(options)
        .arg("--directory")
        .arg(destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| failed)?;
    if !result.success() {
        return Err(failed);
    }
    Ok(json!({"state":"stopped"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::registry::Role;
    use std::fs;

    #[test]
    fn branch_review_is_read_only_and_confirmation_binds_branch_and_commit() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("site");
        let state = root.path().join("state");
        fs::create_dir(&source).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&source)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", root.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=Example",
                    "-c",
                    "user.email=demo@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-b", "main"]);
        fs::write(
            source.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices: {worker: {command: echo}}\n",
        )
        .unwrap();
        git(&["add", "parcela.yaml"]);
        git(&["commit", "-m", "initial"]);
        git(&["branch", "feature/local"]);
        let manifest = config::Manifest::load(&source.join("parcela.yaml")).unwrap();
        let id = Registry::open(&state, true)
            .unwrap()
            .unwrap()
            .adopt(&manifest, &source, Role::Primary, "primary")
            .unwrap()
            .id;
        let review = |new, branch: &str, key| {
            review_or_create(
                &state,
                &id,
                "review",
                "session",
                key,
                Some((new, branch.to_owned())),
            )
        };
        for (new, name) in [
            (false, "main"),
            (false, "absent"),
            (true, "feature/local"),
            (true, "--force"),
            (true, "bad..name"),
        ] {
            assert_eq!(review(new, name, None).unwrap_err().0, 400);
        }
        let plan = review(true, "feature/new", None).unwrap();
        assert_eq!(plan["revision"], git(&["rev-parse", "HEAD"]));
        assert_eq!(plan["branch"], "feature/new");
        assert_eq!(
            review(false, "feature/local", None).unwrap()["mode"],
            "existing"
        );
        assert_eq!(git(&["branch", "--list", "feature/new"]), "");
        let key = plan["confirmation"].as_str();
        assert_eq!(review(true, "feature/other", key).unwrap_err().0, 409);
        assert_eq!(review(false, "feature/local", key).unwrap_err().0, 409);
        git(&["commit", "--allow-empty", "-m", "changed"]);
        assert_eq!(review(true, "feature/new", key).unwrap_err().0, 409);
        assert!(!root.path().join("site-review").exists());
        fs::create_dir(source.join(".jj")).unwrap();
        assert!(checkout::review_branch(&source, "feature/new", true).is_err());
    }

    #[test]
    fn review_rejects_duplicate_names_invalid_paths_and_other_sessions() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("src");
        let state = root.path().join("state");
        fs::create_dir_all(source.join(".git")).unwrap();
        fs::write(
            source.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices: {worker: {command: echo}}\n",
        )
        .unwrap();
        let manifest = config::Manifest::load(&source.join("parcela.yaml")).unwrap();
        let id = Registry::open(&state, true)
            .unwrap()
            .unwrap()
            .adopt(&manifest, &source, Role::Primary, "primary")
            .unwrap()
            .id;
        let mut jobs = Jobs::default();
        for bad in [
            "../other",
            "name?directory=/tmp",
            "--revision",
            "a%2fb",
            "name?new=",
            "name?existing=%00",
            "name?new=%zz",
        ] {
            assert_eq!(
                jobs.respond("GET", &format!("{id}/{bad}"), "salt", &state)
                    .0,
                400
            );
        }
        let review = |name: &str| review_or_create(&state, &id, name, "salt", None, None);
        assert_eq!(review("primary").unwrap_err().0, 409);
        let plan = review("signup").unwrap();
        assert_eq!(plan["revision"], "HEAD");
        let confirmation = plan["confirmation"].as_str().unwrap();
        for (name, session) in [("signup", "other"), ("different", "salt")] {
            assert_eq!(
                review_or_create(&state, &id, name, session, Some(confirmation), None)
                    .unwrap_err()
                    .0,
                409
            );
        }
        let destination = Path::new(plan["destination"].as_str().unwrap());
        assert_eq!(
            destination,
            root.path().canonicalize().unwrap().join("src-signup")
        );
        assert!(!destination.exists());
        fs::create_dir(destination).unwrap();
        assert_eq!(review("signup").unwrap_err().0, 409);
        let moved = root.path().join("moved");
        fs::rename(&source, &moved).unwrap();
        fs::create_dir_all(source.join(".git")).unwrap();
        fs::copy(moved.join("parcela.yaml"), source.join("parcela.yaml")).unwrap();
        assert_eq!(review("trial").unwrap_err().0, 409);
    }
}
