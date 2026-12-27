//! Filesystem helpers for releases.

use std::path::{Path, PathBuf};

use lithium_core::{LithiumError, Result};

/// Atomically point `link` at `target`.
///
/// On Unix this creates a temporary symlink and renames it over the old link,
/// so readers see either the old or the new release, never a missing path.
pub fn switch_current(link: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        let temp = link.with_file_name(format!(
            ".{}.tmp-{}",
            link.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("current"),
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp);
        std::os::unix::fs::symlink(target, &temp).map_err(|source| LithiumError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, link).map_err(|source| LithiumError::Io {
            path: link.to_path_buf(),
            source,
        })?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let absolute = if target.is_absolute() {
            target.to_path_buf()
        } else {
            std::env::current_dir()?.join(target)
        };
        if link.exists() || std::fs::symlink_metadata(link).is_ok() {
            let meta = std::fs::symlink_metadata(link)?;
            if meta.file_type().is_dir() || meta.file_type().is_symlink() {
                std::fs::remove_dir_all(link).or_else(|_| std::fs::remove_file(link))?;
            } else {
                std::fs::remove_file(link)?;
            }
        }
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(&absolute)
            .stdin(std::process::Stdio::null())
            .output()?;
        if !status.status.success() {
            return Err(LithiumError::Internal(format!(
                "cannot create directory junction: {}",
                String::from_utf8_lossy(&status.stderr).trim()
            )));
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link, target);
        Err(LithiumError::Internal(
            "atomic release switching is not supported on this platform".into(),
        ))
    }
}

/// Recursively copy `src` into `dst`, skipping `.git` and symbolic links.
///
/// Symbolic links in repository content are skipped so a repository cannot
/// point a release at files outside the checkout.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    let entries = std::fs::read_dir(src).map_err(|source| LithiumError::Io {
        path: src.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(&name);
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            copy_tree(&from, &to)?;
        } else if file_type.is_file() {
            std::fs::copy(&from, &to).map_err(|source| LithiumError::Io {
                path: to.clone(),
                source,
            })?;
        }
    }
    Ok(())
}

/// Mark a release directory read-only (Unix only). Best effort: failures are
/// reported to the caller as a list of warnings.
pub fn freeze_tree(root: &Path) -> Vec<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut warnings = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        let mut dirs = Vec::new();
        while let Some(dir) = stack.pop() {
            dirs.push(dir.clone());
            let Ok(entries) = std::fs::read_dir(&dir) else {
                warnings.push(format!("cannot read {}", dir.display()));
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.file_type().is_dir() {
                    stack.push(path);
                } else {
                    // Keep executable bits: application binaries live in the
                    // release directory and must stay executable for the
                    // application user.
                    let mode = meta.permissions().mode();
                    // Group-readable only: native releases are owned by the
                    // application's own group and must not be readable by other
                    // applications or local users. Static releases stay readable
                    // by the Caddy group (lithium).
                    let frozen = if mode & 0o111 != 0 { 0o550 } else { 0o440 };
                    if let Err(e) =
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(frozen))
                    {
                        warnings.push(format!("cannot restrict {}: {e}", path.display()));
                    }
                }
            }
        }
        for dir in dirs.into_iter().rev() {
            if let Err(e) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o550)) {
                warnings.push(format!("cannot restrict {}: {e}", dir.display()));
            }
        }
        warnings
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        Vec::new()
    }
}

/// Make a release tree writable again so it can be removed.
pub fn thaw_tree(root: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.file_type().is_dir() {
                    stack.push(path);
                } else {
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = root;
    }
}

/// Remove a release directory, thawing permissions first.
pub fn remove_release(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    thaw_tree(path);
    std::fs::remove_dir_all(path).map_err(|source| LithiumError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Create a link to persistent data inside a release. On Unix this is a
/// symlink; on other platforms the existing directory is left in place.
pub fn link_persistent(release_dir: &Path, relative: &str, data_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let link = release_dir.join(relative);
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        if let Ok(meta) = std::fs::symlink_metadata(&link) {
            if meta.file_type().is_symlink() || meta.file_type().is_file() {
                std::fs::remove_file(&link)?;
            } else {
                std::fs::remove_dir_all(&link)?;
            }
        }
        std::os::unix::fs::symlink(data_dir, &link).map_err(|source| LithiumError::Io {
            path: link.clone(),
            source,
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = (link, data_dir);
    }
    Ok(())
}

/// Validate a relative path used for persistent data directories.
pub fn validate_relative(relative: &str) -> Result<()> {
    lithium_core::validation::validate_relative_path("persistent directory", relative, false)
}

/// Path helper for resolving a path relative to a base without escaping it.
pub fn safe_join(base: &Path, relative: &str) -> Result<PathBuf> {
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\\') {
        return Err(LithiumError::Invalid("invalid relative path".into()));
    }
    if relative == "." {
        return Ok(base.to_path_buf());
    }
    let mut out = base.to_path_buf();
    for component in relative.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(LithiumError::Invalid("invalid relative path".into()));
        }
        out.push(component);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_tree_skips_git_and_symlinks() {
        let root = std::env::temp_dir().join(format!("lithium-fs-{}", uuid::Uuid::new_v4()));
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join(".git")).unwrap();
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join(".git").join("config"), "x").unwrap();
        std::fs::write(src.join("file.txt"), "data").unwrap();
        std::fs::write(src.join("sub").join("nested.txt"), "nested").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", src.join("escape")).unwrap();
        copy_tree(&src, &dst).unwrap();
        assert!(!dst.join(".git").exists());
        assert!(dst.join("file.txt").exists());
        assert!(dst.join("sub").join("nested.txt").exists());
        assert!(!dst.join("escape").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn switch_current_replaces_link_atomically() {
        let root = std::env::temp_dir().join(format!("lithium-fs-{}", uuid::Uuid::new_v4()));
        let r1 = root.join("releases").join("one");
        let r2 = root.join("releases").join("two");
        std::fs::create_dir_all(&r1).unwrap();
        std::fs::create_dir_all(&r2).unwrap();
        std::fs::write(r1.join("v"), "1").unwrap();
        std::fs::write(r2.join("v"), "2").unwrap();
        let current = root.join("current");
        switch_current(&current, &r1).unwrap();
        assert_eq!(std::fs::read_to_string(current.join("v")).unwrap(), "1");
        switch_current(&current, &r2).unwrap();
        assert_eq!(std::fs::read_to_string(current.join("v")).unwrap(), "2");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn freeze_tree_preserves_executable_bit_and_removes_write_bits() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("lithium-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let binary = root.join("app");
        let data = root.join("file.txt");
        std::fs::write(&binary, "bin").unwrap();
        std::fs::write(&data, "data").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o644)).unwrap();
        let warnings = freeze_tree(&root);
        assert!(warnings.is_empty(), "{warnings:?}");
        let bin_mode = std::fs::metadata(&binary).unwrap().permissions().mode() & 0o777;
        let data_mode = std::fs::metadata(&data).unwrap().permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
        assert_eq!(bin_mode, 0o550);
        assert_eq!(data_mode, 0o440);
        assert_eq!(dir_mode, 0o550);
        thaw_tree(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn safe_join_rejects_escape() {
        let base = Path::new("/var/lib/lithium/apps/demo/data");
        assert_eq!(safe_join(base, "uploads").unwrap(), base.join("uploads"));
        assert_eq!(safe_join(base, ".").unwrap(), base);
        assert!(safe_join(base, "../etc").is_err());
        assert!(safe_join(base, "/etc").is_err());
    }
}
