use std::fs::Metadata;
use std::path::Path;

#[cfg(any(test, target_os = "macos"))]
const MACOS_SF_DATALESS: u32 = 0x4000_0000;
#[cfg(any(test, windows))]
const WINDOWS_FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
#[cfg(any(test, windows))]
const WINDOWS_FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
#[cfg(any(test, windows))]
const WINDOWS_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

pub fn listing_checks_cloud_only() -> bool {
    cfg!(any(test, target_os = "macos", windows))
}

pub fn is_cloud_only(path: &Path) -> bool {
    #[cfg(test)]
    {
        if fake_matches(path) {
            return true;
        }
    }
    if !listing_checks_cloud_only() {
        return false;
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => platform_metadata_is_cloud_only(&metadata),
        Err(_) => false,
    }
}

pub fn is_cloud_only_with_metadata(path: &Path, metadata: &Metadata) -> bool {
    #[cfg(test)]
    {
        if fake_matches(path) {
            return true;
        }
    }
    #[cfg(not(test))]
    {
        let _ = path;
    }
    platform_metadata_is_cloud_only(metadata)
}

pub fn skip_note(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("skipped 1 cloud-only file".into()),
        n => Some(format!("skipped {n} cloud-only files")),
    }
}

pub fn append_skip_note(output: &mut String, count: usize) {
    let Some(note) = skip_note(count) else {
        return;
    };
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(&note);
}

pub fn read_note() -> &'static str {
    "Note: this file is cloud-only; reading it may download the contents."
}

#[cfg(any(test, target_os = "macos"))]
pub fn macos_flags_are_cloud_only(flags: u32) -> bool {
    flags & MACOS_SF_DATALESS != 0
}

#[cfg(any(test, windows))]
pub fn windows_attributes_are_cloud_only(attributes: u32) -> bool {
    attributes
        & (WINDOWS_FILE_ATTRIBUTE_OFFLINE
            | WINDOWS_FILE_ATTRIBUTE_RECALL_ON_OPEN
            | WINDOWS_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

fn platform_metadata_is_cloud_only(metadata: &Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        return macos_flags_are_cloud_only(metadata.st_flags());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return windows_attributes_are_cloud_only(metadata.file_attributes());
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = metadata;
        false
    }
}

#[cfg(test)]
struct FakeCloudOnly {
    root: std::path::PathBuf,
    names: std::collections::HashSet<std::ffi::OsString>,
}

#[cfg(test)]
static FAKES: std::sync::Mutex<Vec<FakeCloudOnly>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn fake_matches(path: &Path) -> bool {
    let fakes = FAKES.lock().unwrap_or_else(|poison| poison.into_inner());
    fakes.iter().any(|fake| fake_entry_matches(fake, path))
}

#[cfg(test)]
fn fake_entry_matches(fake: &FakeCloudOnly, path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    if !fake.names.contains(name) {
        return false;
    }
    path.starts_with(&fake.root)
        || path
            .canonicalize()
            .ok()
            .zip(fake.root.canonicalize().ok())
            .is_some_and(|(path, root)| path.starts_with(root))
}

#[cfg(test)]
pub struct FakeCloudOnlyGuard {
    root: std::path::PathBuf,
}

#[cfg(test)]
impl FakeCloudOnlyGuard {
    pub fn install(root: &Path, names: &[&str]) -> Self {
        let entry = FakeCloudOnly {
            root: root.to_path_buf(),
            names: names.iter().map(std::ffi::OsString::from).collect(),
        };
        FAKES
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(entry);
        Self {
            root: root.to_path_buf(),
        }
    }
}

#[cfg(test)]
impl Drop for FakeCloudOnlyGuard {
    fn drop(&mut self) {
        FAKES
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .retain(|fake| fake.root != self.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn linux_production_detector_treats_ordinary_files_as_local() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("local.txt");
        fs::write(&path, "local\n").unwrap();
        assert!(!is_cloud_only(&path));
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(!is_cloud_only_with_metadata(&path, &metadata));
        assert!(listing_checks_cloud_only());
    }

    #[test]
    fn injected_detector_marks_named_files_under_the_fixture_root() {
        let temp = tempfile::tempdir().unwrap();
        let cloud = temp.path().join("cloud.txt");
        let local = temp.path().join("local.txt");
        fs::write(&cloud, "cloud\n").unwrap();
        fs::write(&local, "local\n").unwrap();
        let _guard = FakeCloudOnlyGuard::install(temp.path(), &["cloud.txt"]);
        assert!(listing_checks_cloud_only());
        assert!(is_cloud_only(&cloud));
        assert!(!is_cloud_only(&local));
        let metadata = fs::symlink_metadata(&cloud).unwrap();
        assert!(is_cloud_only_with_metadata(&cloud, &metadata));
    }

    #[test]
    fn skip_note_uses_singular_and_plural_wording() {
        assert_eq!(skip_note(0), None);
        assert_eq!(skip_note(1).as_deref(), Some("skipped 1 cloud-only file"));
        assert_eq!(
            skip_note(37).as_deref(),
            Some("skipped 37 cloud-only files")
        );
        let mut output = String::from("local.txt");
        append_skip_note(&mut output, 37);
        assert_eq!(output, "local.txt\nskipped 37 cloud-only files");
    }

    #[test]
    fn platform_flag_helpers_match_documented_cloud_only_bits() {
        assert!(!macos_flags_are_cloud_only(0));
        assert!(macos_flags_are_cloud_only(MACOS_SF_DATALESS));
        assert!(macos_flags_are_cloud_only(MACOS_SF_DATALESS | 0x1));
        assert!(!windows_attributes_are_cloud_only(0));
        assert!(windows_attributes_are_cloud_only(
            WINDOWS_FILE_ATTRIBUTE_OFFLINE
        ));
        assert!(windows_attributes_are_cloud_only(
            WINDOWS_FILE_ATTRIBUTE_RECALL_ON_OPEN
        ));
        assert!(windows_attributes_are_cloud_only(
            WINDOWS_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        ));
        assert!(!windows_attributes_are_cloud_only(0x0000_0020));
    }
}
