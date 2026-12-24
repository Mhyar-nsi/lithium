//! Build strategies: native, static, Dockerfile and Railpack.
//!
//! Build commands always run as the unprivileged lithiumd user with a clean
//! environment. When a per-user systemd manager is available, build commands
//! are wrapped in a transient systemd scope to apply cgroup memory and CPU
//! limits; otherwise an explicit warning is written to the deployment log.

use std::path::{Path, PathBuf};
use std::time::Duration;

use lithium_core::model::{Application, BuildStrategy};
use lithium_core::{LithiumError, Result};
use serde_json::{json, Value};

use crate::fsutil::{copy_tree, safe_join};
use crate::logger::LogSink;
use crate::process::{run_capture, run_logged, CancelToken};
use crate::strategy::{resolve_base_dir, DeploymentPlan};

/// Railpack major version supported by this release.
pub const SUPPORTED_RAILPACK_MAJOR: u64 = 0;

/// Input for one build.
pub struct BuildRequest<'a> {
    pub app: &'a Application,
    pub deployment_id: &'a str,
    pub plan: &'a DeploymentPlan,
    pub repo_dir: Option<&'a Path>,
    pub work_dir: &'a Path,
    pub release_dir: &'a Path,
    pub build_env: &'a [(String, String)],
    pub cache_dir: &'a Path,
    pub railpack_path: &'a str,
    pub logs: &'a LogSink,
    pub cancel: &'a CancelToken,
    pub memory_mb: u64,
    pub cpu_quota_percent: u32,
    pub timeout_secs: u64,
    pub use_systemd_scope: bool,
}

/// Produced artifacts of a build.
#[derive(Debug, Clone)]
pub struct BuildArtifacts {
    pub release_dir: Option<PathBuf>,
    pub image: Option<String>,
    pub metadata: Value,
    pub warnings: Vec<String>,
}

/// Execute the build described by `plan` and prepare a release.
pub fn build(req: &BuildRequest<'_>) -> Result<BuildArtifacts> {
    match req.plan.strategy {
        BuildStrategy::Native | BuildStrategy::Static => build_release(req),
        BuildStrategy::Dockerfile => build_dockerfile(req),
        BuildStrategy::Railpack => build_railpack(req),
        BuildStrategy::Compose => Err(LithiumError::Invalid(
            "compose deployments are handled by the deployment engine".into(),
        )),
    }
}

fn build_release(req: &BuildRequest<'_>) -> Result<BuildArtifacts> {
    let logs = req.logs;
    let source = match req.repo_dir {
        Some(repo) => resolve_base_dir(repo, &req.app.build.base_dir)?
            .ok_or_else(|| LithiumError::Invalid("base directory could not be resolved".into()))?,
        None => {
            let dir = req.work_dir.join("source");
            std::fs::create_dir_all(&dir)?;
            dir
        }
    };

    let mut envs: Vec<(String, String)> = req.build_env.to_vec();
    if req.app.build.cache {
        std::fs::create_dir_all(req.cache_dir)?;
        let cache = req.cache_dir.display().to_string();
        envs.push(("NPM_CONFIG_CACHE".into(), format!("{cache}/npm")));
        envs.push(("PIP_CACHE_DIR".into(), format!("{cache}/pip")));
        envs.push(("GOCACHE".into(), format!("{cache}/go-build")));
        envs.push(("GOMODCACHE".into(), format!("{cache}/go-mod")));
        envs.push(("CARGO_HOME".into(), format!("{cache}/cargo")));
        envs.push(("COMPOSER_CACHE_DIR".into(), format!("{cache}/composer")));
        envs.push(("XDG_CACHE_HOME".into(), format!("{cache}/xdg")));
        logs.info("Build cache is enabled for this application");
    }

    if let Some(command) = req
        .plan
        .build_command
        .as_deref()
        .filter(|c| !c.trim().is_empty())
    {
        run_build_command(req, &source, command, &envs)?;
    }

    if req.cancel.is_cancelled() {
        return Err(LithiumError::Build("cancelled".into()));
    }

    // Prepare a fresh immutable release directory.
    if req.release_dir.exists() {
        crate::fsutil::remove_release(req.release_dir)?;
    }
    match req.plan.strategy {
        BuildStrategy::Static => {
            let output_dir = req.plan.output_dir.as_deref().ok_or_else(|| {
                LithiumError::Invalid("static output directory is not set".into())
            })?;
            let output = safe_join(&source, output_dir)?;
            let canonical_source = source.canonicalize()?;
            let canonical_output = output.canonicalize().map_err(|_| {
                LithiumError::Invalid(format!(
                    "static output directory '{output_dir}' was not produced by the build"
                ))
            })?;
            if !canonical_output.starts_with(&canonical_source) || !canonical_output.is_dir() {
                return Err(LithiumError::Invalid(format!(
                    "static output directory '{output_dir}' is outside the project or not a directory"
                )));
            }
            copy_tree(&canonical_output, req.release_dir)?;
            logs.info(format!("Prepared static release from '{output_dir}'"));
        }
        _ => {
            std::fs::create_dir_all(req.release_dir)?;
            if req.repo_dir.is_some() {
                copy_tree(&source, req.release_dir)?;
            }
            logs.info("Prepared release directory from project sources");
        }
    }

    Ok(BuildArtifacts {
        release_dir: Some(req.release_dir.to_path_buf()),
        image: None,
        metadata: json!({
            "strategy": req.plan.strategy.as_str(),
            "builder": if req.plan.build_command.is_some() { "custom" } else { "native" },
            "detected": req.plan.detected,
        }),
        warnings: Vec::new(),
    })
}

fn run_build_command(
    req: &BuildRequest<'_>,
    cwd: &Path,
    command: &str,
    envs: &[(String, String)],
) -> Result<()> {
    let logs = req.logs;
    let timeout = Duration::from_secs(req.timeout_secs);
    logs.info(format!(
        "Running build command with memory limit {} MiB and CPU quota {}%",
        req.memory_mb, req.cpu_quota_percent
    ));
    let outcome = if req.use_systemd_scope && cfg!(target_os = "linux") {
        logs.info("Applying build limits through a systemd user scope");
        let tasks_max = 512;
        let args: Vec<String> = vec![
            "--user".into(),
            "--scope".into(),
            "--pipe".into(),
            "--quiet".into(),
            "-p".into(),
            format!("MemoryMax={}M", req.memory_mb),
            "-p".into(),
            format!("CPUQuota={}%", req.cpu_quota_percent),
            "-p".into(),
            format!("TasksMax={tasks_max}"),
            "--".into(),
            "/bin/sh".into(),
            "-c".into(),
            command.to_string(),
        ];
        run_logged(
            "systemd-run",
            &args,
            Some(cwd),
            envs,
            timeout,
            req.cancel,
            logs,
            "build command",
        )?
    } else {
        if cfg!(target_os = "linux") {
            logs.warn(
                "systemd user scope is not available; build runs without per-build cgroup limits",
            );
        }
        run_shell(command, cwd, envs, timeout, req.cancel, logs)?
    };
    if outcome.cancelled || req.cancel.is_cancelled() {
        return Err(LithiumError::Build("cancelled".into()));
    }
    if outcome.timed_out {
        return Err(LithiumError::Build(format!(
            "build timed out after {} seconds",
            req.timeout_secs
        )));
    }
    if !outcome.success {
        return Err(LithiumError::Build(format!(
            "build command failed with exit code {:?}",
            outcome.exit_code
        )));
    }
    Ok(())
}

fn run_shell(
    command: &str,
    cwd: &Path,
    envs: &[(String, String)],
    timeout: Duration,
    cancel: &CancelToken,
    logs: &LogSink,
) -> Result<crate::process::RunOutcome> {
    #[cfg(unix)]
    {
        let args = vec!["-c".to_string(), command.to_string()];
        run_logged(
            "/bin/sh",
            &args,
            Some(cwd),
            envs,
            timeout,
            cancel,
            logs,
            "build command",
        )
    }
    #[cfg(windows)]
    {
        let args = vec!["/C".to_string(), command.to_string()];
        run_logged(
            "cmd",
            &args,
            Some(cwd),
            envs,
            timeout,
            cancel,
            logs,
            "build command",
        )
    }
}

fn container_cli(runtime: lithium_core::model::RuntimeKind) -> Result<&'static str> {
    match runtime {
        lithium_core::model::RuntimeKind::Docker => Ok("docker"),
        lithium_core::model::RuntimeKind::Podman => Ok("podman"),
        lithium_core::model::RuntimeKind::Systemd => Err(LithiumError::Invalid(
            "OCI build strategies require the podman or docker runtime".into(),
        )),
    }
}

fn build_dockerfile(req: &BuildRequest<'_>) -> Result<BuildArtifacts> {
    let repo = req
        .repo_dir
        .ok_or_else(|| LithiumError::Invalid("Dockerfile builds require a repository".into()))?;
    let base = resolve_base_dir(repo, &req.app.build.base_dir)?
        .ok_or_else(|| LithiumError::Invalid("base directory could not be resolved".into()))?;
    let program = container_cli(req.app.runtime)?;
    let image = req
        .plan
        .image
        .clone()
        .ok_or_else(|| LithiumError::Invalid("image name is not set".into()))?;
    let dockerfile = req.app.build.dockerfile.as_deref().unwrap_or("Dockerfile");
    let context_dir = match req.app.build.build_context.as_deref() {
        Some(ctx) => safe_join(&base, ctx)?,
        None => base.clone(),
    };
    if !context_dir.is_dir() {
        return Err(LithiumError::Invalid(format!(
            "build context '{}' does not exist",
            context_dir.display()
        )));
    }
    let dockerfile_path = safe_join(&base, dockerfile)?;
    if !dockerfile_path.is_file() {
        return Err(LithiumError::Invalid(format!(
            "Dockerfile '{dockerfile}' does not exist"
        )));
    }
    // Dockerfile path is made relative to the context when it lives inside it.
    let dockerfile_arg = dockerfile_path
        .strip_prefix(&context_dir)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| dockerfile_path.display().to_string());

    let mut args: Vec<String> = vec![
        "build".into(),
        "-f".into(),
        dockerfile_arg,
        "-t".into(),
        image.clone(),
        "--label".into(),
        "managed-by=lithium".into(),
    ];
    if let Some(stage) = &req.app.build.target_stage {
        args.push("--target".into());
        args.push(stage.clone());
    }
    for arg in &req.app.build.build_args {
        args.push("--build-arg".into());
        args.push(arg.clone());
    }
    args.push(".".into());

    req.logs
        .info(format!("Building image {image} with {program}"));
    let outcome = run_logged(
        program,
        &args,
        Some(&context_dir),
        req.build_env,
        Duration::from_secs(req.timeout_secs),
        req.cancel,
        req.logs,
        "container build",
    )?;
    if outcome.cancelled || req.cancel.is_cancelled() {
        return Err(LithiumError::Build("cancelled".into()));
    }
    if outcome.timed_out {
        return Err(LithiumError::Build(format!(
            "image build timed out after {} seconds",
            req.timeout_secs
        )));
    }
    if !outcome.success {
        return Err(LithiumError::Build(format!(
            "image build failed with exit code {:?}",
            outcome.exit_code
        )));
    }
    Ok(BuildArtifacts {
        release_dir: None,
        image: Some(image.clone()),
        metadata: json!({
            "strategy": "dockerfile",
            "builder": program,
            "image": image,
            "detected": req.plan.detected,
        }),
        warnings: Vec::new(),
    })
}

fn build_railpack(req: &BuildRequest<'_>) -> Result<BuildArtifacts> {
    let repo = req
        .repo_dir
        .ok_or_else(|| LithiumError::Invalid("Railpack builds require a repository".into()))?;
    let base = resolve_base_dir(repo, &req.app.build.base_dir)?
        .ok_or_else(|| LithiumError::Invalid("base directory could not be resolved".into()))?;
    let image = req
        .plan
        .image
        .clone()
        .ok_or_else(|| LithiumError::Invalid("image name is not set".into()))?;

    // Validate the installed Railpack version before building.
    let version_output = run_capture(
        req.railpack_path,
        &["--version".to_string()],
        Some(&base),
        Duration::from_secs(30),
    )
    .map_err(|e| {
        LithiumError::Build(format!(
            "Railpack is not available at '{}': {e}",
            req.railpack_path
        ))
    })?;
    let version = version_output
        .split_whitespace()
        .find(|token| token.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or(version_output.trim())
        .trim_start_matches('v')
        .to_string();
    let major = version
        .split('.')
        .next()
        .and_then(|m| m.parse::<u64>().ok())
        .ok_or_else(|| LithiumError::Build(format!("cannot parse Railpack version '{version}'")))?;
    if major != SUPPORTED_RAILPACK_MAJOR {
        return Err(LithiumError::Build(format!(
            "unsupported Railpack version '{version}': this Lithium release supports Railpack {SUPPORTED_RAILPACK_MAJOR}.x"
        )));
    }
    req.logs.info(format!("Using Railpack {version}"));

    let args: Vec<String> = vec![
        "build".into(),
        base.display().to_string(),
        "--name".into(),
        image.clone(),
    ];
    let outcome = run_logged(
        req.railpack_path,
        &args,
        Some(&base),
        req.build_env,
        Duration::from_secs(req.timeout_secs),
        req.cancel,
        req.logs,
        "Railpack build",
    )?;
    if outcome.cancelled || req.cancel.is_cancelled() {
        return Err(LithiumError::Build("cancelled".into()));
    }
    if outcome.timed_out {
        return Err(LithiumError::Build(format!(
            "Railpack build timed out after {} seconds",
            req.timeout_secs
        )));
    }
    if !outcome.success {
        return Err(LithiumError::Build(format!(
            "Railpack build failed with exit code {:?}",
            outcome.exit_code
        )));
    }
    Ok(BuildArtifacts {
        release_dir: None,
        image: Some(image.clone()),
        metadata: json!({
            "strategy": "railpack",
            "builder": "railpack",
            "railpack_version": version,
            "image": image,
        }),
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logger::LogSink;
    use crate::strategy::plan_deployment;
    use chrono::Utc;
    use lithium_core::model::{ApplicationInput, RuntimeKind};

    fn app(strategy: BuildStrategy, runtime: RuntimeKind) -> Application {
        Application {
            id: "demo".into(),
            name: "Demo".into(),
            description: String::new(),
            repo_url: None,
            branch: "main".into(),
            commit_sha: None,
            build_strategy: strategy,
            runtime,
            build: Default::default(),
            health: Default::default(),
            resources: Default::default(),
            port: None,
            restart_policy: "on-failure".into(),
            startup_timeout_secs: 30,
            shutdown_timeout_secs: 15,
            enabled: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_deployed_at: None,
        }
    }

    #[test]
    fn native_release_copies_sources_and_skips_git() {
        let root = std::env::temp_dir().join(format!("lithium-build-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git").join("config"), "x").unwrap();
        std::fs::write(repo.join("app.js"), "console.log('hi')").unwrap();
        let mut app = app(BuildStrategy::Native, RuntimeKind::Systemd);
        app.build.start_command = Some("node app.js".into());
        let plan = plan_deployment(&app, Some(&repo), "dep1").unwrap();
        let logs = LogSink::create(&root.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let release = root.join("release");
        let req = BuildRequest {
            app: &app,
            deployment_id: "dep1",
            plan: &plan,
            repo_dir: Some(&repo),
            work_dir: &root.join("work"),
            release_dir: &release,
            build_env: &[],
            cache_dir: &root.join("cache"),
            railpack_path: "railpack",
            logs: &logs,
            cancel: &cancel,
            memory_mb: 512,
            cpu_quota_percent: 100,
            timeout_secs: 60,
            use_systemd_scope: false,
        };
        let artifacts = build(&req).unwrap();
        assert!(artifacts.release_dir.unwrap().join("app.js").exists());
        assert!(!release.join(".git").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn static_release_requires_output_directory() {
        let root = std::env::temp_dir().join(format!("lithium-build-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("dist")).unwrap();
        std::fs::write(repo.join("dist").join("index.html"), "<h1>hi</h1>").unwrap();
        let mut app = app(BuildStrategy::Static, RuntimeKind::Systemd);
        app.build.output_dir = Some("dist".into());
        let plan = plan_deployment(&app, Some(&repo), "dep1").unwrap();
        let logs = LogSink::create(&root.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let release = root.join("release");
        {
            let req = BuildRequest {
                app: &app,
                deployment_id: "dep1",
                plan: &plan,
                repo_dir: Some(&repo),
                work_dir: &root.join("work"),
                release_dir: &release,
                build_env: &[],
                cache_dir: &root.join("cache"),
                railpack_path: "railpack",
                logs: &logs,
                cancel: &cancel,
                memory_mb: 512,
                cpu_quota_percent: 100,
                timeout_secs: 60,
                use_systemd_scope: false,
            };
            build(&req).unwrap();
        }
        assert!(release.join("index.html").exists());

        app.build.output_dir = Some("missing".into());
        let plan = plan_deployment(&app, Some(&repo), "dep2").unwrap();
        let release2 = root.join("release2");
        let req = BuildRequest {
            app: &app,
            deployment_id: "dep2",
            plan: &plan,
            repo_dir: Some(&repo),
            work_dir: &root.join("work"),
            release_dir: &release2,
            build_env: &[],
            cache_dir: &root.join("cache"),
            railpack_path: "railpack",
            logs: &logs,
            cancel: &cancel,
            memory_mb: 512,
            cpu_quota_percent: 100,
            timeout_secs: 60,
            use_systemd_scope: false,
        };
        assert!(build(&req).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compose_strategy_is_not_built_by_builder() {
        let mut app = app(BuildStrategy::Compose, RuntimeKind::Docker);
        app.repo_url = Some("https://github.com/example/app.git".into());
        let dir = std::env::temp_dir().join(format!("lithium-build-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let plan = plan_deployment(&app, Some(&dir), "dep1").unwrap();
        let logs = LogSink::create(&dir.join("log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let req = BuildRequest {
            app: &app,
            deployment_id: "dep1",
            plan: &plan,
            repo_dir: Some(&dir),
            work_dir: &dir,
            release_dir: &dir.join("release"),
            build_env: &[],
            cache_dir: &dir.join("cache"),
            railpack_path: "railpack",
            logs: &logs,
            cancel: &cancel,
            memory_mb: 512,
            cpu_quota_percent: 100,
            timeout_secs: 60,
            use_systemd_scope: false,
        };
        assert!(build(&req).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn application_input_supports_restart_settings() {
        let input = ApplicationInput::default();
        assert_eq!(input.restart_policy, "on-failure");
        assert_eq!(input.startup_timeout_secs, 30);
    }
}
