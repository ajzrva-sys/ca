use std::path::Path;
use std::process::Command;

#[test]
fn linux_binary_confines_paths_and_blocks_network_or_this_is_not_linux() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let bin = env!("CARGO_BIN_EXE_ca");
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    let outside = root.path().join("outside");
    std::fs::create_dir(&work).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("hidden.txt"), "hidden-secret").unwrap();
    let result = work.join("result.txt");
    let script = "import pathlib,socket,sys\nwork, outside, result = sys.argv[1:]\ndef probe(action):\n\ttry:\n\t\taction()\n\t\treturn 'ok'\n\texcept OSError:\n\t\treturn 'err'\nlines = [\n\t'read=' + probe(lambda: pathlib.Path(work, 'visible.txt').write_text('v')),\n\t'denied=' + probe(lambda: pathlib.Path(outside, 'hidden.txt').read_text()),\n\t'tcp=' + probe(lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM)),\n\t'udp=' + probe(lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM)),\n]\npathlib.Path(result).write_text('\\n'.join(lines) + '\\n')\n";
    std::fs::write(work.join("visible.txt"), "v").unwrap();
    let request = format!(
        "{{\"roots\":[\"{}\"],\"read_only_roots\":[],\"temporary_directory\":\"{}\",\"network_allowed\":false,\"host_credentials\":false,\"host_credentials_writable\":false,\"proxy_port\":null,\"hide_other_processes\":true,\"denied_paths\":[],\"protected_paths\":[]}}",
        json_path(&work),
        json_path(&work)
    );
    let output = Command::new(bin)
        .arg("--internal-linux-confine")
        .arg(&request)
        .arg("--")
        .arg("/usr/bin/python3")
        .arg("-c")
        .arg(script)
        .arg(&work)
        .arg(&outside)
        .arg(&result)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &work)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let report = std::fs::read_to_string(&result).unwrap_or_default();
    assert!(
        output.status.success(),
        "confined probe failed: {} {report}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains("denied=err"), "{report}");
    assert!(report.contains("tcp=err"), "{report}");
    assert!(report.contains("udp=err"), "{report}");
    assert_eq!(
        std::fs::read_to_string(outside.join("hidden.txt")).unwrap(),
        "hidden-secret"
    );
}

fn json_path(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}
