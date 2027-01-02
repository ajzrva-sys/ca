use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub(crate) fn run(
    source: &str,
    destination: &str,
    delete: bool,
    dry_run: bool,
    backup_dir: Option<&str>,
    files: Option<&[String]>,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let started = Instant::now();
    let source_contents = source.ends_with('/');
    let source_root = local_directory(source)?;
    let destination_root = destination_root(destination, &source_root, source_contents)?;
    if !dry_run {
        fs::create_dir_all(&destination_root)
            .with_context(|| format!("create sync destination {}", destination_root.display()))?;
    }
    let selected = selected_files(files)?;
    let mut source_entries = collect_tree(&source_root, selected.as_ref())?;
    source_entries.sort_by(|left, right| left.relative.cmp(&right.relative));
    let mut output = Vec::new();
    for entry in &source_entries {
        check_timeout(started, timeout)?;
        apply_source_entry(entry, &destination_root, backup_dir, dry_run, &mut output)?;
    }
    if delete {
        let keep = source_entries
            .iter()
            .map(|entry| entry.relative.clone())
            .collect::<BTreeSet<_>>();
        delete_extras(
            &destination_root,
            &keep,
            selected.as_ref(),
            dry_run,
            started,
            timeout,
            &mut output,
        )?;
    }
    Ok(output)
}

struct TreeEntry {
    relative: PathBuf,
    source: PathBuf,
    metadata: fs::Metadata,
}

fn local_directory(value: &str) -> Result<PathBuf> {
    let path = Path::new(value.trim_end_matches('/'));
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        bail!("local sync path must be one normalized absolute path");
    }
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("inspect local sync path {}", path.display()))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        bail!("local sync path must be a real directory");
    }
    Ok(path.to_path_buf())
}

fn destination_root(
    destination: &str,
    source_root: &Path,
    source_contents: bool,
) -> Result<PathBuf> {
    let path = Path::new(destination.trim_end_matches('/'));
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        bail!("local sync destination must be one normalized absolute path");
    }
    if source_contents || destination.ends_with('/') {
        Ok(path.to_path_buf())
    } else {
        let name = source_root
            .file_name()
            .context("local sync source has no directory name")?;
        Ok(path.join(name))
    }
}

fn selected_files(files: Option<&[String]>) -> Result<Option<BTreeSet<PathBuf>>> {
    let Some(files) = files else {
        return Ok(None);
    };
    let mut selected = BTreeSet::new();
    for file in files {
        let relative = PathBuf::from(file);
        if relative.as_os_str().is_empty()
            || relative.is_absolute()
            || relative.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::CurDir | Component::RootDir
                )
            })
        {
            bail!("local sync file list escaped its source root");
        }
        selected.insert(relative);
    }
    Ok(Some(selected))
}

fn collect_tree(root: &Path, selected: Option<&BTreeSet<PathBuf>>) -> Result<Vec<TreeEntry>> {
    let mut entries = Vec::new();
    collect_tree_inner(root, root, selected, &mut entries)?;
    Ok(entries)
}

fn collect_tree_inner(
    root: &Path,
    current: &Path,
    selected: Option<&BTreeSet<PathBuf>>,
    entries: &mut Vec<TreeEntry>,
) -> Result<()> {
    for entry in fs::read_dir(current).with_context(|| format!("read {}", current.display()))? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .context("local sync entry escaped its source root")?
            .to_path_buf();
        if relative
            .components()
            .any(|component| component.as_os_str() == ".codex-team-conflicts")
        {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            if selected.is_none_or(|files| files.iter().any(|file| file.starts_with(&relative))) {
                entries.push(TreeEntry {
                    relative: relative.clone(),
                    source: path.clone(),
                    metadata,
                });
                collect_tree_inner(root, &path, selected, entries)?;
            }
            continue;
        }
        if selected.is_none_or(|files| files.contains(&relative)) {
            if !metadata.is_file() && !metadata.file_type().is_symlink() {
                bail!("local sync encountered an unsupported file type");
            }
            entries.push(TreeEntry {
                relative,
                source: path,
                metadata,
            });
        }
    }
    Ok(())
}

fn apply_source_entry(
    entry: &TreeEntry,
    destination_root: &Path,
    backup_dir: Option<&str>,
    dry_run: bool,
    output: &mut Vec<u8>,
) -> Result<()> {
    let destination = destination_root.join(&entry.relative);
    let existing = match fs::symlink_metadata(&destination) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if entry.metadata.is_dir() && !entry.metadata.file_type().is_symlink() {
        if existing
            .as_ref()
            .is_some_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        {
            if existing.as_ref().is_some_and(|metadata| {
                metadata.permissions().mode() & 0o7777
                    != entry.metadata.permissions().mode() & 0o7777
            }) {
                record_change(output, ".d..p......", 0, &entry.relative, true)?;
                if !dry_run {
                    fs::set_permissions(
                        &destination,
                        fs::Permissions::from_mode(entry.metadata.permissions().mode() & 0o7777),
                    )?;
                }
            }
            return Ok(());
        }
        if existing.is_some() {
            backup_or_replace(
                &destination,
                destination_root,
                backup_dir,
                &entry.relative,
                dry_run,
            )?;
        }
        record_change(output, "cd+++++++++", 0, &entry.relative, true)?;
        if !dry_run {
            fs::create_dir_all(&destination)?;
            fs::set_permissions(
                &destination,
                fs::Permissions::from_mode(entry.metadata.permissions().mode() & 0o7777),
            )?;
        }
        return Ok(());
    }
    let needs_transfer = match &existing {
        None => true,
        Some(metadata) => entry_differs(entry, metadata, &destination)?,
    };
    if !needs_transfer {
        return Ok(());
    }
    if existing.is_some() {
        backup_or_replace(
            &destination,
            destination_root,
            backup_dir,
            &entry.relative,
            dry_run,
        )?;
    }
    let itemized = if existing.is_none() {
        if entry.metadata.file_type().is_symlink() {
            "cL+++++++++"
        } else {
            ">f+++++++++"
        }
    } else if entry.metadata.file_type().is_symlink() {
        ">L.s......."
    } else {
        ">f.s......."
    };
    record_change(
        output,
        itemized,
        entry.metadata.len(),
        &entry.relative,
        false,
    )?;
    if !dry_run {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_entry(entry, &destination)?;
    }
    Ok(())
}

fn entry_differs(
    entry: &TreeEntry,
    destination_metadata: &fs::Metadata,
    destination: &Path,
) -> Result<bool> {
    if entry.metadata.file_type().is_symlink() != destination_metadata.file_type().is_symlink()
        || entry.metadata.is_file() != destination_metadata.is_file()
        || entry.metadata.permissions().mode() & 0o7777
            != destination_metadata.permissions().mode() & 0o7777
    {
        return Ok(true);
    }
    if entry.metadata.file_type().is_symlink() {
        return Ok(fs::read_link(&entry.source)? != fs::read_link(destination)?);
    }
    if entry.metadata.len() != destination_metadata.len() {
        return Ok(true);
    }
    Ok(fs::read(&entry.source)? != fs::read(destination)?)
}

fn copy_entry(entry: &TreeEntry, destination: &Path) -> Result<()> {
    if fs::symlink_metadata(destination).is_ok() {
        fs::remove_file(destination).or_else(|_| fs::remove_dir_all(destination))?;
    }
    if entry.metadata.file_type().is_symlink() {
        symlink(fs::read_link(&entry.source)?, destination)?;
        set_mtime(destination, entry.metadata.modified().ok(), true)?;
        return Ok(());
    }
    let mut input = File::open(&entry.source)?;
    let mut output = File::create(destination)?;
    let mut buffer = [0_u8; 8192];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count])?;
    }
    output.flush()?;
    fs::set_permissions(
        destination,
        fs::Permissions::from_mode(entry.metadata.permissions().mode() & 0o7777),
    )?;
    set_mtime(destination, entry.metadata.modified().ok(), false)?;
    Ok(())
}

fn backup_or_replace(
    destination: &Path,
    destination_root: &Path,
    backup_dir: Option<&str>,
    relative: &Path,
    dry_run: bool,
) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    if let Some(backup_dir) = backup_dir {
        let backup_root = destination_root.join(backup_dir);
        let backup_path = backup_root.join(relative);
        if let Some(parent) = backup_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(destination, &backup_path).with_context(|| {
            format!(
                "preserve conflicting destination {} at {}",
                destination.display(),
                backup_path.display()
            )
        })?;
        return Ok(());
    }
    let metadata = fs::symlink_metadata(destination)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(destination)?;
    } else {
        fs::remove_file(destination)?;
    }
    Ok(())
}

fn delete_extras(
    destination_root: &Path,
    keep: &BTreeSet<PathBuf>,
    selected: Option<&BTreeSet<PathBuf>>,
    dry_run: bool,
    started: Instant,
    timeout: Duration,
    output: &mut Vec<u8>,
) -> Result<()> {
    if !destination_root.exists() {
        return Ok(());
    }
    let mut extras = Vec::new();
    collect_destination_extras(
        destination_root,
        destination_root,
        keep,
        selected,
        &mut extras,
    )?;
    extras.sort_by(|left, right| right.cmp(left));
    for relative in extras {
        check_timeout(started, timeout)?;
        record_change(
            output,
            "*deleting",
            0,
            &relative,
            relative_is_dir(destination_root, &relative),
        )?;
        if !dry_run {
            let path = destination_root.join(&relative);
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

fn collect_destination_extras(
    root: &Path,
    current: &Path,
    keep: &BTreeSet<PathBuf>,
    selected: Option<&BTreeSet<PathBuf>>,
    extras: &mut Vec<PathBuf>,
) -> Result<()> {
    if !current.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .context("local sync destination entry escaped its root")?
            .to_path_buf();
        if relative
            .components()
            .any(|component| component.as_os_str() == ".codex-team-conflicts")
        {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        let selected_here = selected.is_none_or(|files| {
            files.contains(&relative) || files.iter().any(|file| file.starts_with(&relative))
        });
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            collect_destination_extras(root, &path, keep, selected, extras)?;
            if selected_here && !keep.contains(&relative) {
                extras.push(relative);
            }
            continue;
        }
        if selected_here && !keep.contains(&relative) {
            extras.push(relative);
        }
    }
    Ok(())
}

fn relative_is_dir(root: &Path, relative: &Path) -> bool {
    fs::symlink_metadata(root.join(relative))
        .map(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        .unwrap_or(false)
}

fn record_change(
    output: &mut Vec<u8>,
    itemized: &str,
    length: u64,
    relative: &Path,
    directory: bool,
) -> Result<()> {
    let mut name = relative
        .as_os_str()
        .to_str()
        .context("local sync path is not UTF-8")?
        .replace('\\', "/");
    if directory && !name.ends_with('/') {
        name.push('/');
    }
    writeln!(output, "{itemized}\t{length}\t{name}")?;
    Ok(())
}

fn set_mtime(path: &Path, modified: Option<SystemTime>, symlink_entry: bool) -> Result<()> {
    let Some(modified) = modified else {
        return Ok(());
    };
    let duration = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        libc::timespec {
            tv_sec: duration.as_secs() as libc::time_t,
            tv_nsec: duration.subsec_nanos() as libc::c_long,
        },
    ];
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .context("local sync path contains an interior NUL")?;
    let flags = if symlink_entry {
        libc::AT_SYMLINK_NOFOLLOW
    } else {
        0
    };
    let result = unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), flags) };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).context("preserve local sync timestamp");
    }
    Ok(())
}

fn check_timeout(started: Instant, timeout: Duration) -> Result<()> {
    if started.elapsed() > timeout {
        bail!("local sync exceeded its configured timeout");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn fixture() -> Result<(TempDir, PathBuf, PathBuf)> {
        let root = TempDir::new()?;
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&source)?;
        fs::create_dir(&destination)?;
        Ok((root, source, destination))
    }

    #[test]
    fn local_sync_copies_without_rsync_and_preserves_mode_and_symlink() -> Result<()> {
        let (_root, source, destination) = fixture()?;
        let file = source.join("movie.bin");
        fs::write(&file, b"payload")?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640))?;
        symlink("movie.bin", source.join("link"))?;
        let output = run(
            &format!("{}/", source.display()),
            &format!("{}/", destination.display()),
            false,
            false,
            None,
            None,
            Duration::from_secs(5),
        )?;
        let text = String::from_utf8(output)?;
        assert!(text.contains(">f+++++++++"));
        assert_eq!(fs::read(destination.join("movie.bin"))?, b"payload");
        assert_eq!(
            fs::metadata(destination.join("movie.bin"))?
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        assert_eq!(
            fs::read_link(destination.join("link"))?,
            Path::new("movie.bin")
        );
        Ok(())
    }

    #[test]
    fn local_sync_delete_and_keep_both_match_archive_semantics() -> Result<()> {
        let (_root, source, destination) = fixture()?;
        fs::write(source.join("keep.bin"), b"fresh")?;
        fs::write(destination.join("keep.bin"), b"stale")?;
        fs::write(destination.join("extra.bin"), b"remove-me")?;
        let dry = run(
            &format!("{}/", source.display()),
            &format!("{}/", destination.display()),
            true,
            true,
            None,
            None,
            Duration::from_secs(5),
        )?;
        let dry_text = String::from_utf8(dry)?;
        assert!(dry_text.contains(">f.s......."));
        assert!(dry_text.contains("*deleting"));
        assert_eq!(fs::read(destination.join("keep.bin"))?, b"stale");
        run(
            &format!("{}/", source.display()),
            &format!("{}/", destination.display()),
            false,
            false,
            Some(".codex-team-conflicts/abcd"),
            None,
            Duration::from_secs(5),
        )?;
        assert_eq!(fs::read(destination.join("keep.bin"))?, b"fresh");
        assert_eq!(
            fs::read(destination.join(".codex-team-conflicts/abcd/keep.bin"))?,
            b"stale"
        );
        run(
            &format!("{}/", source.display()),
            &format!("{}/", destination.display()),
            true,
            false,
            None,
            None,
            Duration::from_secs(5),
        )?;
        assert!(!destination.join("extra.bin").exists());
        Ok(())
    }

    #[test]
    fn local_sync_honors_file_list_and_excludes_unlisted_paths() -> Result<()> {
        let (_root, source, destination) = fixture()?;
        fs::create_dir(source.join("nested"))?;
        fs::write(source.join("nested/keep.bin"), b"keep")?;
        fs::write(source.join("skip.bin"), b"skip")?;
        run(
            &format!("{}/", source.display()),
            &format!("{}/", destination.display()),
            false,
            false,
            None,
            Some(&["nested/keep.bin".to_string()]),
            Duration::from_secs(5),
        )?;
        assert_eq!(fs::read(destination.join("nested/keep.bin"))?, b"keep");
        assert!(!destination.join("skip.bin").exists());
        Ok(())
    }
}
