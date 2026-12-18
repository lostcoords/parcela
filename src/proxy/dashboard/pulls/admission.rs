//! A GitHub approval is necessary, but never starts a guest on its own.
use super::{
    Github, Host, INVALID, Login, Result, Value, Viewer, checks::Report, github, guest, json,
    signed_listing, source,
};

const CHANGED: &str = "Review changed or ineligible. Refresh and inspect the current commit.";
const APPROVAL: &str = "Your latest GitHub review must approve this exact commit.";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Approval {
    pull_id: u64,
    review_id: u64,
    author: u64,
    reviewer: u64,
    number: u64,
    head: String,
    base: String,
    base_sha: String,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Approval {
    pub(super) fn valid(&self, policy: &Github, owner: &Viewer) -> bool {
        authorize(policy, self.number, &self.head, Some(owner))
            .is_ok_and(|current| current == *self)
    }
}

fn id(value: &Value) -> Result<u64> {
    value.as_u64().filter(|n| *n > 0).ok_or(INVALID)
}

fn authorize(
    config: &Github,
    number: u64,
    head: &str,
    viewer: Option<&Viewer>,
) -> Result<Approval> {
    let (repo, repo_id) = config.pin().ok_or(INVALID)?;
    let listing = signed_listing(config, viewer)?;
    let reviewer = id(&listing["reviewer"])?;
    let row = listing["pulls"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .find(|row| row["number"] == number)
        .ok_or(CHANGED)?;
    let base = listing["default_branch"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)?;
    if row["draft"] != false
        || row["source"] != "same"
        || row["head_sha"] != head
        || row["base"] != base
    {
        return Err(CHANGED);
    }
    let rest = |endpoint: &str| -> Result<Value> {
        serde_json::from_slice(&github(config, viewer, &[endpoint], 2 * 1024 * 1024)?)
            .map_err(|_| INVALID)
    };
    let endpoint = format!("repos/{repo}/pulls/{number}");
    let pull = rest(&endpoint)?;
    let author = id(&pull["user"]["id"])?;
    if pull["number"] != number
        || pull["state"] != "open"
        || pull["draft"] != false
        || pull["base"]["repo"]["id"] != repo_id
        || pull["base"]["ref"] != base
        || pull["base"]["sha"] != row["base_sha"]
        || pull["head"]["repo"]["id"] != repo_id
        || pull["head"]["sha"] != head
        || author == reviewer
        || !config.preview_authors.iter().any(|v| v.get() == author)
    {
        return Err(CHANGED);
    }

    // GitHub returns reviews chronologically. Refuse even a possibly
    // truncated page: a later review can supersede an approval.
    let reviews = rest(&format!("{endpoint}/reviews?per_page=100"))?;
    let reviews = reviews
        .as_array()
        .filter(|r| r.len() < 100)
        .ok_or(APPROVAL)?;
    let review = reviews
        .iter()
        .rev()
        .find(|r| r["user"]["id"] == reviewer)
        .ok_or(APPROVAL)?;
    if review["state"] != "APPROVED" || review["commit_id"] != head {
        return Err(APPROVAL);
    }
    Ok(Approval {
        pull_id: id(&pull["id"])?,
        review_id: id(&review["id"])?,
        author,
        reviewer,
        number,
        head: head.to_owned(),
        base: base.to_owned(),
        base_sha: row["base_sha"].as_str().ok_or(INVALID)?.to_owned(),
    })
}

pub(super) struct Plan {
    pub(super) approved: Approval,
    viewer: Option<Login>,
    source: source::Bundle,
    image: guest::Image,
}

impl Plan {
    pub(super) fn prepare(
        config: &Github,
        number: u64,
        head: &str,
        viewer: Option<Login>,
    ) -> Result<Self> {
        let approved = authorize(config, number, head, viewer.as_deref())?;
        let source = source::fetch(config, head, viewer.as_deref())?;
        let image = guest::inspect(config)?;
        let plan = Self {
            approved,
            viewer,
            source,
            image,
        };
        plan.recheck(config)?;
        Ok(plan)
    }

    pub(super) fn summary(&self) -> Value {
        let a = &self.approved;
        json!({"number":a.number,"head_sha":a.head,"base_sha":a.base_sha,"base":a.base,
            "author":a.author,"reviewer":a.reviewer,"review_id":a.review_id,
            "files":self.source.files,"tree":self.source.tree,"source_sha256":self.source.sha256,
            "kernel_sha256":self.image.kernel,"image_sha256":self.image.initrd})
    }

    fn recheck(&self, config: &Github) -> Result<()> {
        if authorize(
            config,
            self.approved.number,
            &self.approved.head,
            self.viewer.as_deref(),
        )? != self.approved
        {
            return Err(CHANGED);
        }
        Ok(())
    }

    fn current(&self, config: &Github) -> Result<()> {
        self.recheck(config)?;
        if &Host::current().map_err(|_| CHANGED)?.github != config {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(super) fn capture(self, config: &Github) -> Result<Vec<u8>> {
        let report = Report::default();
        let frame = guest::capture(config, &self.image, &self.source.bytes, || {
            self.current(config)?;
            report.begin(config, &self.approved.head);
            Ok(())
        })?;
        self.current(config)?;
        report.captured();
        Ok(frame)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(super) fn interact(
        self,
        config: &Github,
        controller: &super::interactive::Controller,
    ) -> Result<()> {
        let check = || {
            controller.active()?;
            self.current(config)?;
            controller.active()
        };
        let report = Report::default();
        guest::launch(
            config,
            &self.image,
            &self.source.bytes,
            || {
                check()?;
                report.launch(
                    config,
                    &self.approved.head,
                    self.viewer
                        .as_ref()
                        .and_then(|v| v.check.clone())
                        .map(|target| (target, self.approved.number)),
                );
                Ok(())
            },
            true,
            |command| controller.run(command, check, &report),
        )
    }
}

#[cfg(test)]
mod check;
