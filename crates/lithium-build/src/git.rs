//! Git repository checkout with safe argument handling.

use std::path::Path;
use std::time::Duration;

use lithium_core::validation::{validate_commit_sha, validate_git_ref, validate_repo_url};
use lithium_core::{LithiumError, Result};

use crate::logger::LogSink;
use crate::process::{run_capture, run_logged, CancelToken};

/// Clone timeout for a single Git operation.
const GIT_TIMEOUT: Duration = Duration::from_secs(600);

/// Git client bound to a configured executable path.
#[derive(Debug, Clone)]
pub struct GitClient {
    pub git_path: String,
}

impl GitClient {
    pub fn new(git_path: impl Into<String>) -> Self {
        Self {
            git_path: git_path.into(),
        }
    }

    /// Clone `repo_url` at `branch` into `dest` and check out an exact commit.
    /// Returns the full commit SHA that was checked out.
    pub fn clone(
        &self,
        repo_url: &str,
        branch: &str,
        commit: Option<&str>,
        dest: &Path,
        cancel: &CancelToken,
        logs: &LogSink,
    ) -> Result<String> {
        validate_repo_url(repo_url)?;
        validate_git_ref(branch)?;
        if let Some(sha) = commit {
            validate_commit_sha(sha)?;
        }
        self.clone_inner(repo_url, branch, commit, dest, cancel, logs)
    }

    fn clone_inner(
        &self,
        repo_url: &str,
        branch: &str,
        commit: Option<&str>,
        dest: &Path,
        cancel: &CancelToken,
        logs: &LogSink,
    ) -> Result<String> {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        logs.info(format!("Cloning branch '{branch}' (shallow)"));
        let args: Vec<String> = vec![
            "clone".into(),
            "--depth".into(),
            "1".into(),
            "--single-branch".into(),
            "--no-tags".into(),
            "--branch".into(),
            branch.into(),
            "--".into(),
            repo_url.into(),
            dest.display().to_string(),
        ];
        let outcome = run_logged(
            &self.git_path,
            &args,
            None,
            &[],
            GIT_TIMEOUT,
            cancel,
            logs,
            "git clone",
        )?;
        if outcome.cancelled {
            return Err(LithiumError::Build("cancelled".into()));
        }
        if outcome.timed_out {
            return Err(LithiumError::Build("git clone timed out".into()));
        }
        if !outcome.success {
            return Err(LithiumError::Build(format!(
                "git clone failed with exit code {:?}",
                outcome.exit_code
            )));
        }

        if let Some(commit) = commit {
            let head = self.rev_parse(dest)?;
            if !head.starts_with(&commit.to_ascii_lowercase()) && commit != head {
                logs.info(format!("Fetching exact commit {commit}"));
                let fetch_args: Vec<String> = vec![
                    "fetch".into(),
                    "--depth".into(),
                    "1".into(),
                    "origin".into(),
                    commit.into(),
                ];
                let outcome = run_logged(
                    &self.git_path,
                    &fetch_args,
                    Some(dest),
                    &[],
                    GIT_TIMEOUT,
                    cancel,
                    logs,
                    "git fetch",
                )?;
                if !outcome.success {
                    return Err(LithiumError::Build(format!(
                        "git fetch of commit {commit} failed with exit code {:?}",
                        outcome.exit_code
                    )));
                }
                let checkout_args: Vec<String> =
                    vec!["checkout".into(), "--detach".into(), commit.into()];
                let outcome = run_logged(
                    &self.git_path,
                    &checkout_args,
                    Some(dest),
                    &[],
                    GIT_TIMEOUT,
                    cancel,
                    logs,
                    "git checkout",
                )?;
                if !outcome.success {
                    return Err(LithiumError::Build(format!(
                        "git checkout of commit {commit} failed with exit code {:?}",
                        outcome.exit_code
                    )));
                }
            }
        }
        let sha = self.rev_parse(dest)?;
        validate_commit_sha(&sha)?;
        logs.info(format!("Checked out commit {sha}"));
        Ok(sha.to_ascii_lowercase())
    }

    fn rev_parse(&self, dest: &Path) -> Result<String> {
        let args: Vec<String> = vec!["rev-parse".into(), "HEAD".into()];
        let out = run_capture(&self.git_path, &args, Some(dest), Duration::from_secs(30))?;
        let sha = out.trim().to_string();
        if sha.is_empty() {
            return Err(LithiumError::Build(
                "git rev-parse returned an empty commit SHA".into(),
            ));
        }
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logger::LogSink;

    fn git_available() -> bool {
        std::process::Command::new("git")
            .args(["--version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn init_repo(dir: &Path) -> String {
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let _ = run(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "initial"]);
        let first = run(&["rev-parse", "HEAD"]);
        std::fs::write(dir.join("second.txt"), "second\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "second"]);
        first
    }

    #[test]
    fn rejects_unsafe_urls_and_refs() {
        let client = GitClient::new("git");
        let dir = std::env::temp_dir().join(format!("lithium-git-{}", uuid::Uuid::new_v4()));
        let logs = LogSink::create(&dir.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        assert!(client
            .clone(
                "--upload-pack=evil",
                "main",
                None,
                &dir.join("a"),
                &cancel,
                &logs
            )
            .is_err());
        assert!(client
            .clone(
                "https://example.com/repo.git",
                "--upload-pack=x",
                None,
                &dir.join("b"),
                &cancel,
                &logs
            )
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clones_exact_commit_from_local_repository() {
        if !git_available() {
            return;
        }
        let root = std::env::temp_dir().join(format!("lithium-git-{}", uuid::Uuid::new_v4()));
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let first = init_repo(&source);
        let dest = root.join("checkout");
        let logs = LogSink::create(&root.join("clone.log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let client = GitClient::new("git");
        // Local path is used only to exercise the checkout logic without network.
        let sha = client
            .clone_inner(
                source.to_str().unwrap(),
                "main",
                Some(&first),
                &dest,
                &cancel,
                &logs,
            )
            .unwrap();
        assert_eq!(sha, first.to_ascii_lowercase());
        assert!(dest.join("README.md").exists());
        assert!(!dest.join("second.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
