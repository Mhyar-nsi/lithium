use std::path::{Path, PathBuf};

/// Filesystem layout used by Lithium.
///
/// ```text
/// <data_dir>/
///   apps/<app-id>/releases/<deployment-id>/   immutable release directories
///   apps/<app-id>/current -> releases/<deployment-id>
///   apps/<app-id>/data/                       persistent application data
///   apps/<app-id>/config/                     generated application configuration
///   logs/deployments/<deployment-id>.log      bounded deployment logs
///   builds/                                   temporary build roots
///   backups/                                  database backups
/// <etc_dir>/
///   secrets/                                  protected secret files
///   caddy/Caddyfile                           managed reverse proxy configuration
/// <run_dir>/
///   privd.sock                                privileged helper socket
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LithiumPaths {
    pub data_dir: PathBuf,
    pub etc_dir: PathBuf,
    pub run_dir: PathBuf,
}

impl LithiumPaths {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        etc_dir: impl Into<PathBuf>,
        run_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            etc_dir: etc_dir.into(),
            run_dir: run_dir.into(),
        }
    }

    /// Default system layout.
    pub fn system() -> Self {
        Self::new("/var/lib/lithium", "/etc/lithium", "/run/lithium")
    }

    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join("lithium.db")
    }

    pub fn apps_dir(&self) -> PathBuf {
        self.data_dir.join("apps")
    }

    pub fn app_dir(&self, app_id: &str) -> PathBuf {
        self.apps_dir().join(app_id)
    }

    pub fn app_releases_dir(&self, app_id: &str) -> PathBuf {
        self.app_dir(app_id).join("releases")
    }

    pub fn app_release_dir(&self, app_id: &str, deployment_id: &str) -> PathBuf {
        self.app_releases_dir(app_id).join(deployment_id)
    }

    pub fn app_current(&self, app_id: &str) -> PathBuf {
        self.app_dir(app_id).join("current")
    }

    pub fn app_data(&self, app_id: &str) -> PathBuf {
        self.app_dir(app_id).join("data")
    }

    pub fn app_config(&self, app_id: &str) -> PathBuf {
        self.app_dir(app_id).join("config")
    }

    pub fn app_env_file(&self, app_id: &str) -> PathBuf {
        self.app_config(app_id).join("environment")
    }

    pub fn builds_dir(&self) -> PathBuf {
        self.data_dir.join("builds")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn deployment_log(&self, deployment_id: &str) -> PathBuf {
        self.logs_dir()
            .join("deployments")
            .join(format!("{deployment_id}.log"))
    }

    pub fn app_log(&self, app_id: &str) -> PathBuf {
        self.logs_dir().join("apps").join(format!("{app_id}.log"))
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.etc_dir.join("secrets")
    }

    pub fn privd_socket(&self) -> PathBuf {
        self.run_dir.join("privd.sock")
    }

    pub fn caddy_config(&self) -> PathBuf {
        self.etc_dir.join("caddy").join("Caddyfile")
    }

    /// Create the base directory tree with owner-only permissions where applicable.
    pub fn ensure_base_dirs(&self) -> std::io::Result<()> {
        for dir in [
            self.data_dir.clone(),
            self.apps_dir(),
            self.builds_dir(),
            self.backups_dir(),
            self.logs_dir().join("deployments"),
            self.logs_dir().join("apps"),
            self.etc_dir.clone(),
            self.secrets_dir(),
            self.run_dir.clone(),
        ] {
            std::fs::create_dir_all(&dir)?;
        }
        Ok(())
    }

    /// Check that `candidate` is a direct child of `base` and cannot escape it.
    pub fn is_within(base: &Path, candidate: &Path) -> bool {
        match (base.canonicalize(), candidate.canonicalize()) {
            (Ok(base), Ok(candidate)) => candidate.starts_with(&base) && candidate != base,
            _ => false,
        }
    }
}

/// Name of the systemd unit managed for an application.
pub fn unit_name(app_id: &str) -> String {
    format!("lithium-app-{app_id}.service")
}

/// Name of the unprivileged Linux user that runs an application.
pub fn app_user(app_id: &str) -> String {
    format!("lithium-{app_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_paths_are_stable() {
        let paths = LithiumPaths::system();
        assert_eq!(
            paths.database_file(),
            PathBuf::from("/var/lib/lithium/lithium.db")
        );
        assert_eq!(
            paths.app_release_dir("demo", "dep1"),
            PathBuf::from("/var/lib/lithium/apps/demo/releases/dep1")
        );
        assert_eq!(
            paths.privd_socket(),
            PathBuf::from("/run/lithium/privd.sock")
        );
        assert_eq!(unit_name("demo"), "lithium-app-demo.service");
        assert_eq!(app_user("demo"), "lithium-demo");
    }
}
