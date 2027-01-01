use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

static BUILD_LOCK: Mutex<()> = Mutex::new(());
static CA_BIN: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn ensure_ca_bin() -> Result<PathBuf, String> {
    if let Some(path) = CA_BIN.get() {
        return Ok(path.clone());
    }
    let _guard = BUILD_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(path) = CA_BIN.get() {
        return Ok(path.clone());
    }
    let path = build_or_locate()?;
    let _ = CA_BIN.set(path.clone());
    Ok(path)
}

fn build_or_locate() -> Result<PathBuf, String> {
    let destination = expected_ca_bin();
    match run_cargo_build() {
        Ok(()) if destination.is_file() => Ok(destination),
        Ok(()) => Err(format!(
            "linux confinement helper is missing after cargo build: {}",
            destination.display()
        )),
        Err(error) => {
            if destination.is_file() && cargo_unavailable(&error) {
                Ok(destination)
            } else {
                Err(error)
            }
        }
    }
}

fn cargo_unavailable(error: &str) -> bool {
    error.contains("could not start cargo")
}

fn run_cargo_build() -> Result<(), String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "build",
        "--locked",
        "--offline",
        "--bin",
        "ca",
    ]);
    if release_profile() {
        command.arg("--release");
    } else {
        command.args(["--profile", "test"]);
    }
    let status = command.status().map_err(|error| {
        format!("linux confinement helper build could not start cargo: {error}")
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "linux confinement helper build failed: cargo build --locked --offline --bin ca exited {status}"
        ))
    }
}

fn expected_ca_bin() -> PathBuf {
    profile_dir().join(if cfg!(windows) { "ca.exe" } else { "ca" })
}

fn profile_dir() -> PathBuf {
    if let Ok(executable) = std::env::current_exe() {
        if let Some(deps) = executable.parent() {
            if deps.file_name().and_then(|name| name.to_str()) == Some("deps") {
                if let Some(profile) = deps.parent() {
                    return profile.to_path_buf();
                }
            }
        }
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
    if release_profile() {
        target.join("release")
    } else {
        target.join("debug")
    }
}

fn release_profile() -> bool {
    if let Ok(executable) = std::env::current_exe() {
        if let Some(deps) = executable.parent() {
            if deps.file_name().and_then(|name| name.to_str()) == Some("deps") {
                return deps
                    .parent()
                    .and_then(|profile| profile.file_name())
                    .and_then(|name| name.to_str())
                    == Some("release");
            }
        }
    }
    !cfg!(debug_assertions)
}
