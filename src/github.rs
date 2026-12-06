use eframe::egui;
use serde::Deserialize;
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const QUERY: &str = "query($owner: String!, $repo: String!) {
  repository(owner: $owner, name: $repo) {
    nameWithOwner url hasIssuesEnabled
    issues(first: 20, states: OPEN, orderBy: {field: UPDATED_AT, direction: DESC}) {
      totalCount nodes { number title url }
    }
    pullRequests(first: 20, states: OPEN, orderBy: {field: UPDATED_AT, direction: DESC}) {
      totalCount nodes { number title url }
    }
  }
}";

#[derive(Deserialize)]
struct Response {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    repository: Repository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    url: String,
    has_issues_enabled: bool,
    issues: Items,
    pull_requests: Items,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Items {
    total_count: u64,
    nodes: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    number: u64,
    title: String,
    url: String,
}

fn load(root: &Path, gh: &Path) -> Result<Repository, String> {
    let output = Command::new(gh)
        .current_dir(root)
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .args([
            "api",
            "graphql",
            "-F",
            "owner={owner}",
            "-F",
            "repo={repo}",
            "-f",
        ])
        .arg(format!("query={QUERY}"))
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => "Install GitHub CLI (gh), then run gh auth login.".into(),
            _ => format!("Could not start GitHub CLI: {error}"),
        })?;
    if !output.status.success() {
        return Err(format!(
            "GitHub CLI ({})\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice::<Response>(&output.stdout)
        .map(|response| response.data.repository)
        .map_err(|error| format!("Could not read the GitHub response: {error}"))
}

impl Items {
    fn show(&self, ui: &mut egui::Ui, heading: &str, list_url: String) {
        ui.hyperlink_to(format!("{heading} ({})", self.total_count), list_url);
        if self.nodes.is_empty() {
            ui.label("None open");
        }
        for item in &self.nodes {
            ui.hyperlink_to(format!("#{} {}", item.number, item.title), &item.url);
        }
    }
}

#[derive(Default)]
pub struct GitHub {
    result: Option<Result<Repository, String>>,
    pending: Option<mpsc::Receiver<Result<Repository, String>>>,
}

impl GitHub {
    pub fn show(&mut self, ui: &mut egui::Ui, root: &Path) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(result) => self.result = Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.result = Some(Err("GitHub worker stopped.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label("Loading GitHub…");
                    return;
                }
            }
            self.pending = None;
        }
        if self.result.is_none() || ui.button("Refresh").clicked() {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let root = root.to_owned();
            let ctx = ui.ctx().clone();
            thread::spawn(move || {
                let _ = tx.send(load(&root, Path::new("gh")));
                ctx.request_repaint();
            });
            ui.label("Loading GitHub…");
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| match &self.result {
            Some(Ok(repo)) => {
                ui.hyperlink_to(&repo.name_with_owner, &repo.url);
                ui.separator();
                repo.pull_requests
                    .show(ui, "Pull requests", format!("{}/pulls", repo.url));
                ui.separator();
                if repo.has_issues_enabled {
                    repo.issues
                        .show(ui, "Issues", format!("{}/issues", repo.url));
                } else {
                    ui.label("Issues are disabled for this repository.");
                }
            }
            Some(Err(error)) => {
                ui.label(error);
            }
            None => (),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn reads_project_specific_github_data_and_reports_cli_errors() {
        let project = tempfile::tempdir().unwrap();
        let cli = project.path().join("gh");
        fs::write(&cli, "#!/bin/sh\ncat response.json\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(project.path().join("response.json"), r#"{"data":{"repository":{
            "nameWithOwner":"team/project","url":"https://github.com/team/project","hasIssuesEnabled":true,
            "issues":{"totalCount":0,"nodes":[]},"pullRequests":{"totalCount":1,"nodes":[
                {"number":7,"title":"Fix build","url":"https://github.com/team/project/pull/7"}]}
        }}}"#).unwrap();
        let repo = load(project.path(), &cli).unwrap();
        assert_eq!(repo.name_with_owner, "team/project");
        assert_eq!(repo.pull_requests.nodes[0].number, 7);
        assert!(repo.issues.nodes.is_empty());
        fs::write(
            &cli,
            "#!/bin/sh\necho 'Sign in with gh auth login' >&2\nexit 1\n",
        )
        .unwrap();
        let error = load(project.path(), &cli).err().unwrap();
        assert!(error.contains("gh auth login"));
    }
}
