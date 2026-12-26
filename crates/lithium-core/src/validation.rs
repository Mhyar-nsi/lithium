use crate::error::{LithiumError, Result};
use crate::model::{ApplicationInput, EnvScope};

const MAX_NAME: usize = 120;
const MAX_COMMAND: usize = 8192;
const MAX_ENV_VALUE: usize = 64 * 1024;

/// Validate an application identifier: 3-40 chars, lowercase alphanumeric and hyphens.
pub fn validate_app_id(id: &str) -> Result<()> {
    let valid_len = (3..=40).contains(&id.len());
    let valid_chars = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let valid_edges = id
        .as_bytes()
        .first()
        .map(|b| b.is_ascii_alphanumeric())
        .unwrap_or(false)
        && id
            .as_bytes()
            .last()
            .map(|b| b.is_ascii_alphanumeric())
            .unwrap_or(false);
    if valid_len && valid_chars && valid_edges && !id.contains("--") {
        Ok(())
    } else {
        Err(LithiumError::Invalid(
            "application id must be 3-40 lowercase letters, digits or hyphens, and start and end with a letter or digit".into(),
        ))
    }
}

/// Generate a URL- and filesystem-safe application identifier from a name.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 32 {
        slug.truncate(32);
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() < 3 {
        slug.push_str("-app");
    }
    slug
}

/// Validate a display name.
pub fn validate_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME {
        return Err(LithiumError::Invalid(format!(
            "name must contain 1-{MAX_NAME} characters"
        )));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(LithiumError::Invalid(
            "name must not contain control characters".into(),
        ));
    }
    Ok(())
}

/// Validate an application configuration before it is persisted.
pub fn validate_application_input(input: &ApplicationInput) -> Result<()> {
    validate_name(&input.name)?;
    if input.description.chars().count() > 2000 {
        return Err(LithiumError::Invalid(
            "description must be at most 2000 characters".into(),
        ));
    }
    if let Some(url) = &input.repo_url {
        validate_repo_url(url)?;
    }
    validate_git_ref(&input.branch)?;
    if let Some(sha) = &input.commit_sha {
        validate_commit_sha(sha)?;
    }
    validate_port_opt(input.port)?;
    if !matches!(
        input.restart_policy.as_str(),
        "on-failure" | "always" | "never"
    ) {
        return Err(LithiumError::Invalid(
            "restart policy must be on-failure, always or never".into(),
        ));
    }
    if input.startup_timeout_secs == 0 || input.startup_timeout_secs > 600 {
        return Err(LithiumError::Invalid(
            "startup timeout must be between 1 and 600 seconds".into(),
        ));
    }
    if input.shutdown_timeout_secs == 0 || input.shutdown_timeout_secs > 600 {
        return Err(LithiumError::Invalid(
            "shutdown timeout must be between 1 and 600 seconds".into(),
        ));
    }
    validate_relative_path("base_dir", &input.build.base_dir, true)?;
    if let Some(dir) = &input.build.output_dir {
        // Static sites may be served straight from the repository root.
        validate_relative_path("output_dir", dir, true)?;
    }
    if let Some(path) = &input.build.dockerfile {
        validate_relative_path("dockerfile", path, false)?;
    }
    if let Some(path) = &input.build.build_context {
        validate_relative_path("build_context", path, true)?;
    }
    if let Some(stage) = &input.build.target_stage {
        if stage.is_empty()
            || stage.len() > 64
            || !stage
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(LithiumError::Invalid("invalid target stage".into()));
        }
    }
    for arg in &input.build.build_args {
        validate_build_arg(arg)?;
    }
    for dir in &input.build.persistent_dirs {
        validate_relative_path("persistent directory", dir, false)?;
    }
    if let Some(cmd) = &input.build.build_command {
        validate_command(cmd)?;
    }
    if let Some(cmd) = &input.build.start_command {
        validate_command(cmd)?;
    }
    if let Some(cmd) = &input.build.build_command {
        if input.build_strategy == crate::model::BuildStrategy::Compose {
            return Err(LithiumError::Invalid(
                "custom build commands are not supported by the compose strategy".into(),
            ));
        }
        if cmd.trim().is_empty() {
            return Err(LithiumError::Invalid(
                "build command must not be empty when set".into(),
            ));
        }
    }
    if let Some(cmd) = &input.build.start_command {
        if cmd.trim().is_empty() {
            return Err(LithiumError::Invalid(
                "start command must not be empty when set".into(),
            ));
        }
    }
    if let Some(path) = &input.health.http_path {
        validate_http_path(path)?;
    }
    if let Some(port) = input.health.tcp_port {
        validate_port(port)?;
    }
    if input.health.timeout_secs == 0 || input.health.timeout_secs > 300 {
        return Err(LithiumError::Invalid(
            "health timeout must be between 1 and 300 seconds".into(),
        ));
    }
    if input.health.interval_secs == 0 || input.health.interval_secs > 300 {
        return Err(LithiumError::Invalid(
            "health interval must be between 1 and 300 seconds".into(),
        ));
    }
    if input.health.retries == 0 || input.health.retries > 100 {
        return Err(LithiumError::Invalid(
            "health retries must be between 1 and 100".into(),
        ));
    }
    if input.health.start_period_secs > 3600 {
        return Err(LithiumError::Invalid(
            "health start period must be at most 3600 seconds".into(),
        ));
    }
    input.resources.validate().map_err(LithiumError::Invalid)?;
    if let Some(mem) = input.build.build_memory_mb {
        if !(64..=1024 * 1024).contains(&mem) {
            return Err(LithiumError::Invalid(
                "build memory must be between 64 and 1048576 MiB".into(),
            ));
        }
    }
    if let Some(quota) = input.build.build_cpu_quota_percent {
        if quota == 0 || quota > 6400 {
            return Err(LithiumError::Invalid(
                "build CPU quota must be between 1 and 6400".into(),
            ));
        }
    }
    if let Some(timeout) = input.build.build_timeout_secs {
        if !(10..=24 * 3600).contains(&timeout) {
            return Err(LithiumError::Invalid(
                "build timeout must be between 10 and 86400 seconds".into(),
            ));
        }
    }
    if input.build_strategy == crate::model::BuildStrategy::Static
        && input.build.output_dir.is_none()
    {
        return Err(LithiumError::Invalid(
            "static deployments require an output directory".into(),
        ));
    }
    if input.build_strategy == crate::model::BuildStrategy::Native
        && input.repo_url.is_none()
        && input.build.start_command.is_none()
    {
        return Err(LithiumError::Invalid(
            "native applications require a repository or a start command".into(),
        ));
    }
    if matches!(
        input.build_strategy,
        crate::model::BuildStrategy::Railpack
            | crate::model::BuildStrategy::Dockerfile
            | crate::model::BuildStrategy::Compose
    ) && matches!(input.runtime, crate::model::RuntimeKind::Systemd)
    {
        return Err(LithiumError::Invalid(
            "container build strategies require the podman or docker runtime".into(),
        ));
    }
    Ok(())
}

/// Validate a repository URL. Embedded credentials are rejected.
pub fn validate_repo_url(url: &str) -> Result<()> {
    let url = url.trim();
    if url.is_empty() || url.len() > 2048 {
        return Err(LithiumError::Invalid(
            "repository URL must contain 1-2048 characters".into(),
        ));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(LithiumError::Invalid(
            "repository URL must not contain whitespace or control characters".into(),
        ));
    }
    if url.starts_with('-') {
        return Err(LithiumError::Invalid(
            "repository URL must not start with a hyphen".into(),
        ));
    }
    let scp_like = !url.contains("://") && url.contains('@') && url.contains(':');
    if scp_like {
        let (user, rest) = url.split_once('@').unwrap_or_default();
        if user.is_empty() || rest.is_empty() || rest.starts_with(':') {
            return Err(LithiumError::Invalid("invalid SSH repository URL".into()));
        }
        return Ok(());
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(LithiumError::Invalid(
            "repository URL must use https://, ssh:// or an SSH SCP-style address".into(),
        ));
    };
    match scheme {
        "https" | "http" | "ssh" => {}
        _ => {
            return Err(LithiumError::Invalid(
                "repository URL scheme must be https, http or ssh".into(),
            ));
        }
    }
    if rest.is_empty() || rest.starts_with('/') {
        return Err(LithiumError::Invalid(
            "repository URL must include a host".into(),
        ));
    }
    if let Some((authority, _)) = rest.split_once('/') {
        if let Some((userinfo, _host)) = authority.rsplit_once('@') {
            if userinfo.contains(':') {
                return Err(LithiumError::Invalid(
                    "repository URL must not contain a password; use a deploy key or credential helper".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Validate a Git branch or tag name.
pub fn validate_git_ref(reference: &str) -> Result<()> {
    if reference.is_empty() || reference.len() > 255 {
        return Err(LithiumError::Invalid(
            "branch must contain 1-255 characters".into(),
        ));
    }
    if reference.starts_with('-')
        || reference.starts_with('/')
        || reference.ends_with('/')
        || reference.ends_with('.')
        || reference.ends_with(".lock")
        || reference.contains("..")
        || reference.contains("//")
        || reference.contains("@{")
        || reference == "@"
    {
        return Err(LithiumError::Invalid("invalid branch name".into()));
    }
    let valid = reference
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+'));
    if !valid {
        return Err(LithiumError::Invalid(
            "branch may contain letters, digits, '-', '_', '.', '/' and '+' only".into(),
        ));
    }
    Ok(())
}

/// Validate a Git commit SHA (7-40 hex characters).
pub fn validate_commit_sha(sha: &str) -> Result<()> {
    let len = sha.len();
    if (7..=40).contains(&len) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(LithiumError::Invalid(
            "commit SHA must be 7-40 hexadecimal characters".into(),
        ))
    }
}

/// Validate a relative filesystem path that stays inside its base directory.
pub fn validate_relative_path(label: &str, path: &str, allow_dot: bool) -> Result<()> {
    if path.is_empty() || path.len() > 512 {
        return Err(LithiumError::Invalid(format!(
            "{label} must contain 1-512 characters"
        )));
    }
    if path.contains('\0') || path.contains('\\') {
        return Err(LithiumError::Invalid(format!(
            "{label} contains forbidden characters"
        )));
    }
    if path.starts_with('/') {
        return Err(LithiumError::Invalid(format!(
            "{label} must be a relative path"
        )));
    }
    if path == "." {
        return if allow_dot {
            Ok(())
        } else {
            Err(LithiumError::Invalid(format!("{label} must not be '.'")))
        };
    }
    for component in path.split('/') {
        if component == ".." || component == "." || component.is_empty() {
            return Err(LithiumError::Invalid(format!(
                "{label} must not contain empty, '.' or '..' segments"
            )));
        }
        if component.chars().any(|c| c.is_control()) {
            return Err(LithiumError::Invalid(format!(
                "{label} contains control characters"
            )));
        }
    }
    Ok(())
}

/// Validate a mount path, which may be absolute for containers.
pub fn validate_mount_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > 512 || path.contains('\0') || path.contains('\\') {
        return Err(LithiumError::Invalid("invalid mount path".into()));
    }
    if path.starts_with('/') {
        if path.split('/').any(|c| c == ".." || c == ".") {
            return Err(LithiumError::Invalid(
                "mount path must not contain '.' or '..' segments".into(),
            ));
        }
        return Ok(());
    }
    validate_relative_path("mount path", path, false)
}

/// Validate a storage volume name.
pub fn validate_volume_name(name: &str) -> Result<()> {
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && name
            .as_bytes()
            .first()
            .map(|b| b.is_ascii_alphanumeric())
            .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(LithiumError::Invalid(
            "volume name must be 1-64 lowercase letters, digits, '-' or '_'".into(),
        ))
    }
}

/// Validate an environment variable key.
pub fn validate_env_key(key: &str) -> Result<()> {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return Err(LithiumError::Invalid(
            "environment key must not be empty".into(),
        ));
    };
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || key.len() > 128
    {
        return Err(LithiumError::Invalid(
            "environment key must match [A-Za-z_][A-Za-z0-9_]* and be at most 128 characters"
                .into(),
        ));
    }
    Ok(())
}

/// Validate an environment variable value.
pub fn validate_env_value(value: &str) -> Result<()> {
    if value.len() > MAX_ENV_VALUE {
        return Err(LithiumError::Invalid(
            "environment value must be at most 65536 bytes".into(),
        ));
    }
    if value.contains('\0') {
        return Err(LithiumError::Invalid(
            "environment value must not contain NUL bytes".into(),
        ));
    }
    Ok(())
}

/// Validate an environment variable scope string.
pub fn parse_env_scope(value: &str) -> Result<EnvScope> {
    EnvScope::parse(value)
        .ok_or_else(|| LithiumError::Invalid("scope must be both, build or runtime".into()))
}

/// Validate a port number.
pub fn validate_port(port: u16) -> Result<()> {
    if port == 0 {
        Err(LithiumError::Invalid(
            "port must be between 1 and 65535".into(),
        ))
    } else {
        Ok(())
    }
}

/// Validate an optional port number.
pub fn validate_port_opt(port: Option<u16>) -> Result<()> {
    match port {
        Some(port) => validate_port(port),
        None => Ok(()),
    }
}

/// Validate a custom command string.
pub fn validate_command(command: &str) -> Result<()> {
    if command.len() > MAX_COMMAND {
        return Err(LithiumError::Invalid(format!(
            "command must be at most {MAX_COMMAND} bytes"
        )));
    }
    if command.contains('\0') {
        return Err(LithiumError::Invalid(
            "command must not contain NUL bytes".into(),
        ));
    }
    Ok(())
}

/// Validate a build argument in `KEY=VALUE` or `KEY` form.
pub fn validate_build_arg(arg: &str) -> Result<()> {
    if arg.is_empty() || arg.len() > 4096 || arg.contains('\0') || arg.starts_with('-') {
        return Err(LithiumError::Invalid("invalid build argument".into()));
    }
    let key = arg.split('=').next().unwrap_or_default();
    validate_env_key(key)
}

/// Validate an HTTP health check path.
pub fn validate_http_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 512
        || !path.starts_with('/')
        || path.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(LithiumError::Invalid(
            "health path must start with '/' and contain no whitespace".into(),
        ));
    }
    Ok(())
}

/// Validate and normalize a domain name to lowercase.
pub fn validate_hostname(hostname: &str) -> Result<String> {
    let host = hostname.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 || !host.contains('.') {
        return Err(LithiumError::Invalid(
            "domain must be a fully qualified name such as app.example.com".into(),
        ));
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(LithiumError::Invalid(format!(
                "domain label '{label}' is invalid"
            )));
        }
    }
    let tld = host.rsplit('.').next().unwrap_or_default();
    if tld.len() < 2 || tld.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LithiumError::Invalid(
            "domain must end with a valid top-level label".into(),
        ));
    }
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    #[test]
    fn app_ids() {
        assert!(validate_app_id("web-1").is_ok());
        assert!(validate_app_id("ab").is_err());
        assert!(validate_app_id("Web").is_err());
        assert!(validate_app_id("../etc").is_err());
        assert!(validate_app_id("-web").is_err());
        assert!(validate_app_id("web--x").is_err());
    }

    #[test]
    fn relative_paths_reject_escape() {
        assert!(validate_relative_path("base", "apps/web", true).is_ok());
        assert!(validate_relative_path("base", ".", true).is_ok());
        assert!(validate_relative_path("base", ".", false).is_err());
        assert!(validate_relative_path("base", "../etc", false).is_err());
        assert!(validate_relative_path("base", "/etc/passwd", false).is_err());
        assert!(validate_relative_path("base", "a//b", false).is_err());
        assert!(validate_relative_path("base", "a\\b", false).is_err());
        assert!(validate_relative_path("base", "a/./b", false).is_err());
    }

    #[test]
    fn repo_urls_reject_credentials_and_bad_schemes() {
        assert!(validate_repo_url("https://github.com/example/app.git").is_ok());
        assert!(validate_repo_url("git@github.com:example/app.git").is_ok());
        assert!(validate_repo_url("ssh://git@github.com/example/app.git").is_ok());
        assert!(validate_repo_url("https://user:secret@github.com/example/app.git").is_err());
        assert!(validate_repo_url("file:///etc/passwd").is_err());
        assert!(validate_repo_url("--upload-pack=evil").is_err());
        assert!(validate_repo_url("ext::sh -c evil").is_err());
    }

    #[test]
    fn branches_and_commits() {
        assert!(validate_git_ref("main").is_ok());
        assert!(validate_git_ref("release/1.2").is_ok());
        assert!(validate_git_ref("--upload-pack=x").is_err());
        assert!(validate_git_ref("a..b").is_err());
        assert!(validate_git_ref("bad branch").is_err());
        assert!(validate_commit_sha("0123456789abcdef0123456789abcdef01234567").is_ok());
        assert!(validate_commit_sha("0123456").is_ok());
        assert!(validate_commit_sha("xyz").is_err());
        assert!(validate_commit_sha("0123456789abcdef0123456789abcdef012345678").is_err());
    }

    #[test]
    fn env_keys_and_values() {
        assert!(validate_env_key("DATABASE_URL").is_ok());
        assert!(validate_env_key("1BAD").is_err());
        assert!(validate_env_key("BAD-KEY").is_err());
        assert!(validate_env_key("").is_err());
        assert!(validate_env_value("line1\nline2").is_ok());
        assert!(validate_env_value("nul\0byte").is_err());
        assert!(validate_env_value(&"a".repeat(MAX_ENV_VALUE + 1)).is_err());
    }

    #[test]
    fn hostnames_are_normalized() {
        assert_eq!(
            validate_hostname("App.Example.COM.").unwrap(),
            "app.example.com"
        );
        assert!(validate_hostname("localhost").is_err());
        assert!(validate_hostname("bad_host.example.com").is_err());
        assert!(validate_hostname("-bad.example.com").is_err());
        assert!(validate_hostname("example.123").is_err());
    }

    #[test]
    fn resource_limits_validated() {
        let limits = ResourceLimits {
            memory_high_mb: Some(256),
            memory_max_mb: Some(512),
            cpu_quota_percent: Some(150),
            cpu_weight: Some(100),
            tasks_max: Some(128),
        };
        assert!(limits.validate().is_ok());
        let bad = ResourceLimits {
            memory_high_mb: Some(1024),
            memory_max_mb: Some(512),
            ..Default::default()
        };
        assert!(bad.validate().is_err());
        let bad_weight = ResourceLimits {
            cpu_weight: Some(0),
            ..Default::default()
        };
        assert!(bad_weight.validate().is_err());
    }

    #[test]
    fn application_input_checks() {
        let mut input = ApplicationInput {
            name: "Demo".into(),
            repo_url: Some("https://github.com/example/app.git".into()),
            ..Default::default()
        };
        assert!(validate_application_input(&input).is_ok());
        let mut static_site = ApplicationInput {
            name: "Site".into(),
            build_strategy: BuildStrategy::Static,
            ..Default::default()
        };
        static_site.build.output_dir = Some(".".into());
        assert!(
            validate_application_input(&static_site).is_ok(),
            "static sites served from the repository root must be valid"
        );
        input.build.output_dir = Some("../escape".into());
        assert!(validate_application_input(&input).is_err());
        input.build.output_dir = None;
        input.build.base_dir = "../escape".into();
        assert!(validate_application_input(&input).is_err());
    }

    #[test]
    fn slugify_produces_valid_ids() {
        assert_eq!(slugify("My Web App!"), "my-web-app");
        assert_eq!(slugify("  "), "-app");
        let id = slugify("A_very_long_name_that_exceeds_the_identifier_length_limit");
        assert!(validate_app_id(&id).is_ok());
    }
}
