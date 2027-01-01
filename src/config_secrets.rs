use crate::config::{ConfigStore, RawApiKeyFinding};
use crate::runtime::{ActiveProfile, RuntimePaths};
use clap::{CommandFactory, Parser};
use sha2::{Digest, Sha256};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

const STAMP_NAME: &str = "raw-api-key-warning.stamp";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrateSecretsCliArgs {
    pub active_profile: ActiveProfile,
    pub dry_run: bool,
    pub yes: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "ca config migrate-secrets",
    bin_name = "ca config migrate-secrets",
    about = "Move raw provider API keys from config into the secret store"
)]
struct RawMigrateSecretsArgs {
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    yes: bool,
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
}

pub fn parse_migrate_secrets_args<I, T>(args: I) -> Result<MigrateSecretsCliArgs, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let mut args = args.into_iter().map(Into::into).collect::<Vec<_>>();
    if args.get(1).and_then(|arg| arg.to_str()) == Some("migrate-secrets") {
        args.remove(1);
    }
    if let Some(first) = args.first_mut() {
        *first = std::ffi::OsString::from("ca config migrate-secrets");
    }
    let raw = RawMigrateSecretsArgs::try_parse_from(args)?;
    let active_profile = ActiveProfile::parse(raw.profile.as_deref()).map_err(|error| {
        RawMigrateSecretsArgs::command()
            .error(clap::error::ErrorKind::InvalidValue, error.to_string())
    })?;
    Ok(MigrateSecretsCliArgs {
        active_profile,
        dry_run: raw.dry_run,
        yes: raw.yes,
    })
}

pub fn raw_api_key_warning(findings: &[RawApiKeyFinding]) -> Option<String> {
    if findings.is_empty() {
        return None;
    }
    let config_path = findings[0].config_path.display();
    let providers = findings
        .iter()
        .map(|finding| finding.provider.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "provider {providers} in {config_path} stores a raw api_key; prefer an environment variable or the provider secret store. Run `ca config migrate-secrets`."
    ))
}

pub fn warn_raw_api_keys_at_startup(profile: &ActiveProfile) {
    let Ok(paths) = RuntimePaths::discover() else {
        return;
    };
    let paths = paths.for_profile(profile);
    let store = ConfigStore::for_profile(paths.config_file.clone(), profile.clone());
    let mut stderr = std::io::stderr();
    let _ = emit_startup_warning(&paths, profile, &store, &mut stderr);
}

pub fn emit_startup_warning(
    paths: &RuntimePaths,
    profile: &ActiveProfile,
    store: &ConfigStore,
    writer: &mut dyn Write,
) -> anyhow::Result<bool> {
    let findings = match store.raw_api_key_findings() {
        Ok(findings) => findings,
        Err(_) => return Ok(false),
    };
    let Some(message) = raw_api_key_warning(&findings) else {
        return Ok(false);
    };
    let stamp_path = warning_stamp_path(paths, profile);
    let fingerprint = warning_fingerprint(&findings);
    if stamp_matches(&stamp_path, &fingerprint) {
        return Ok(false);
    }
    writeln!(writer, "ca: {message}")?;
    let _ = write_warning_stamp(&stamp_path, &fingerprint);
    Ok(true)
}

pub fn run_migrate_secrets_cli(cli: MigrateSecretsCliArgs) -> i32 {
    let paths = match RuntimePaths::discover() {
        Ok(paths) => paths.for_profile(&cli.active_profile),
        Err(_) => {
            eprintln!("ca config migrate-secrets: runtime paths are unavailable");
            return 2;
        }
    };
    let store = ConfigStore::for_profile(paths.config_file.clone(), cli.active_profile.clone());
    match run_migrate_secrets(&store, cli.dry_run, cli.yes, confirm_migration) {
        Ok(output) => {
            print!("{output}");
            0
        }
        Err(error) => {
            eprintln!("ca config migrate-secrets: {error}");
            2
        }
    }
}

pub fn run_migrate_secrets(
    store: &ConfigStore,
    dry_run: bool,
    yes: bool,
    confirm: impl FnOnce(&[RawApiKeyFinding]) -> anyhow::Result<bool>,
) -> anyhow::Result<String> {
    let findings = store.raw_api_key_findings()?;
    if findings.is_empty() {
        return Ok(format!(
            "No raw api_key values found in {}.\n",
            store.path().display()
        ));
    }
    let mut output = String::new();
    output.push_str(&format!(
        "Raw api_key values in {}:\n",
        store.path().display()
    ));
    for finding in &findings {
        if finding.migratable {
            output.push_str(&format!(
                "- provider {}: move the raw key into the secret store\n",
                finding.provider
            ));
        } else {
            output.push_str(&format!(
                "- provider {}: composite api_key is not migrated; replace it with ${{ENV}} or a saved credential\n",
                finding.provider
            ));
        }
    }
    if dry_run {
        output.push_str("Dry run: no files were changed.\n");
        return Ok(output);
    }
    if !findings.iter().any(|finding| finding.migratable) {
        anyhow::bail!("no migratable raw api_key values were found");
    }
    if !yes && !confirm(&findings)? {
        anyhow::bail!("migration cancelled");
    }
    let report = store.migrate_raw_api_keys()?;
    output.push_str(&format!(
        "Migrated provider(s): {}\n",
        report.migrated_providers.join(", ")
    ));
    if let Some(backup) = report.backup_path.as_ref() {
        output.push_str(&format!(
            "Backup (mode 0600): {}\nUndo: copy {} over {}\n",
            backup.display(),
            backup.display(),
            report.config_path.display()
        ));
    }
    if !report.skipped_providers.is_empty() {
        output.push_str(&format!(
            "Left unchanged: {}\n",
            report.skipped_providers.join(", ")
        ));
    }
    Ok(output)
}

fn confirm_migration(findings: &[RawApiKeyFinding]) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("refusing to migrate without --yes when stdin is not a terminal");
    }
    eprint!(
        "Move {} raw api_key value(s) into the secret store? [y/N] ",
        findings.iter().filter(|finding| finding.migratable).count()
    );
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "YES"))
}

fn warning_stamp_path(paths: &RuntimePaths, profile: &ActiveProfile) -> PathBuf {
    paths.profile_data_dir(profile).join(STAMP_NAME)
}

fn warning_fingerprint(findings: &[RawApiKeyFinding]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(findings[0].config_path.to_string_lossy().as_bytes());
    hasher.update(b"\n");
    for finding in findings {
        hasher.update(finding.provider.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

fn stamp_matches(path: &Path, fingerprint: &str) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .is_some_and(|stored| stored.trim() == fingerprint)
}

fn write_warning_stamp(path: &Path, fingerprint: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    file.write_all(fingerprint.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_secrets::{FileProviderSecretStore, ProviderSecretStore};
    use std::sync::Arc;

    fn write_config(path: &Path, api_key: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!(
                r#"[defaults]
provider = "openai"
model = "test-model"

[providers.openai]
base_url = "https://api.example.invalid/v1"
api_key = "{api_key}"
models = ["test-model"]
"#
            ),
        )
        .unwrap();
    }

    fn store_with_secrets(config_path: &Path, secret_root: &Path) -> ConfigStore {
        ConfigStore::with_secret_store(
            config_path,
            Arc::new(FileProviderSecretStore::new(secret_root.to_path_buf())),
        )
    }

    #[test]
    fn migrate_secrets_moves_raw_key_and_leaves_config_loadable() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("config.toml");
        let secret = "raw-migrate-secret-must-not-remain";
        write_config(&config_path, secret);
        let secrets = temp.path().join("credentials");
        let store = store_with_secrets(&config_path, &secrets);

        let output = run_migrate_secrets(&store, false, true, |_| Ok(true)).unwrap();
        let raw = std::fs::read_to_string(&config_path).unwrap();

        assert!(output.contains("Migrated provider(s): openai"), "{output}");
        assert!(output.contains("Undo:"), "{output}");
        assert!(!output.contains(secret), "{output}");
        assert!(!raw.contains(secret), "{raw}");
        assert!(raw.contains("credential://ca/provider/openai"), "{raw}");
        assert_eq!(store.load().unwrap().providers["openai"].api_key, secret);
        let loaded = FileProviderSecretStore::new(secrets)
            .load("openai")
            .unwrap()
            .unwrap();
        assert_eq!(loaded, secret.as_bytes());
        let backup = std::fs::read_dir(temp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains("migrate-secrets") && name.ends_with(".bak"))
            })
            .expect("backup");
        let backup_text = std::fs::read_to_string(&backup).unwrap();
        assert!(backup_text.contains(secret));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn migrate_secrets_dry_run_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("config.toml");
        let secret = "raw-dry-run-secret-must-stay";
        write_config(&config_path, secret);
        let before = std::fs::read(&config_path).unwrap();
        let secrets = temp.path().join("credentials");
        let store = store_with_secrets(&config_path, &secrets);

        let output =
            run_migrate_secrets(&store, true, false, |_| panic!("dry run must not confirm"))
                .unwrap();

        assert!(
            output.contains("Dry run: no files were changed."),
            "{output}"
        );
        assert!(!output.contains(secret), "{output}");
        assert_eq!(std::fs::read(&config_path).unwrap(), before);
        assert!(!secrets.exists());
        assert!(std::fs::read_dir(temp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .all(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_none_or(|name| !name.contains("migrate-secrets"))
            }));
    }

    #[test]
    fn migrate_secrets_without_yes_or_confirm_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("config.toml");
        write_config(&config_path, "raw-confirm-secret");
        let before = std::fs::read(&config_path).unwrap();
        let store = store_with_secrets(&config_path, &temp.path().join("credentials"));

        let error = run_migrate_secrets(&store, false, false, |_| Ok(false))
            .unwrap_err()
            .to_string();

        assert!(error.contains("cancelled"), "{error}");
        assert_eq!(std::fs::read(&config_path).unwrap(), before);
    }

    #[test]
    fn startup_warning_prints_once_and_redacts_the_key() {
        let home = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::from_home(home.path());
        let secret = "raw-startup-secret-must-not-print";
        write_config(&paths.config_file, secret);
        let store = ConfigStore::new(paths.config_file.clone());
        let mut first = Vec::new();
        let mut second = Vec::new();

        assert!(emit_startup_warning(&paths, &ActiveProfile::Default, &store, &mut first).unwrap());
        assert!(
            !emit_startup_warning(&paths, &ActiveProfile::Default, &store, &mut second).unwrap()
        );

        let first = String::from_utf8(first).unwrap();
        assert!(first.contains("provider openai"), "{first}");
        assert!(
            first.contains(&paths.config_file.display().to_string()),
            "{first}"
        );
        assert!(first.contains("raw api_key"), "{first}");
        assert!(!first.contains(secret), "{first}");
        assert!(second.is_empty());
    }

    #[test]
    fn env_reference_does_not_trigger_startup_warning() {
        let home = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::from_home(home.path());
        write_config(&paths.config_file, "${OPENAI_API_KEY}");
        let store = ConfigStore::new(paths.config_file.clone());
        let mut output = Vec::new();

        assert!(
            !emit_startup_warning(&paths, &ActiveProfile::Default, &store, &mut output).unwrap()
        );
        assert!(output.is_empty());
    }

    #[test]
    fn migrate_secrets_cli_parses_dry_run_and_yes() {
        let parsed = parse_migrate_secrets_args([
            "ca",
            "migrate-secrets",
            "--dry-run",
            "--yes",
            "--profile",
            "work",
        ])
        .unwrap();
        assert!(parsed.dry_run);
        assert!(parsed.yes);
        assert_eq!(parsed.active_profile, ActiveProfile::Named("work".into()));
    }
}
