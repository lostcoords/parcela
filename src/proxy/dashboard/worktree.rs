//! A private dashboard review followed by one explicit creation. Directory and revision
//! always come from the selected registration and host settings, never the browser.
use super::auth;
use crate::{
    project::{checkout, config},
    state::registry::Registry,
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
        let pending = |job: &str| {
            (
                202,
                "application/json",
                json!({"job":job}).to_string().into_bytes(),
            )
        };
        let unavailable = (500, "Could not complete the worktree request.");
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
        if self
            .0
            .as_ref()
            .is_some_and(|(_, worker)| !worker.is_finished())
        {
            return reply(Err((409, "Another worktree request is in progress.")));
        }
        let state = state.to_owned();
        let (id, name, session) = (id.to_owned(), name.to_owned(), session.to_owned());
        let job = Uuid::new_v4().to_string();
        let Ok(worker) = Builder::new()
            .name("parcela-worktree".into())
            .spawn(move || review_or_create(&state, &id, &name, &session, confirmation.as_deref()))
        else {
            return reply(Err(unavailable));
        };
        let result = pending(&job);
        self.0 = Some((job, worker));
        result
    }
}

fn review_or_create(
    state: &Path,
    id: &str,
    name: &str,
    session: &str,
    confirmation: Option<&str>,
) -> Outcome {
    let missing = (
        404,
        "Select a registered environment in a Git or jj repository.",
    );
    let registrations = Registry::open(state, false)
        .ok()
        .flatten()
        .ok_or(missing)?
        .list(None)
        .map_err(|_| missing)?;
    let selected = registrations.iter().find(|w| w.id == id).ok_or(missing)?;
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
    let result = Command::new(std::env::current_exe().map_err(|_| failed)?)
        .arg("--state-dir")
        .arg(state)
        .args([
            "--workspace",
            id,
            "create",
            name,
            "--revision",
            revision,
            "--directory",
        ])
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
        for bad in ["../other", "name?directory=/tmp", "--revision", "a%2fb"] {
            assert_eq!(
                jobs.respond("GET", &format!("{id}/{bad}"), "salt", &state)
                    .0,
                400
            );
        }
        let review = |name: &str| review_or_create(&state, &id, name, "salt", None);
        assert_eq!(review("primary").unwrap_err().0, 409);
        let plan = review("signup").unwrap();
        assert_eq!(plan["revision"], "HEAD");
        let confirmation = plan["confirmation"].as_str().unwrap();
        for (name, session) in [("signup", "other"), ("different", "salt")] {
            assert_eq!(
                review_or_create(&state, &id, name, session, Some(confirmation))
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
    }
}
