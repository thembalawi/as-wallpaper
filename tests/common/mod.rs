use std::path::Path;
use std::process::Command;

/// The files git tracks under `root`, or why there are none to scan: no git,
/// no checkout, or a checkout that is not this crate's.
pub fn tracked_files(root: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .map_err(|error| format!("git is not available: {error}"))?;
    if !output.status.success() {
        return Err("this directory is not a git checkout".to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let files: Vec<String> = text
        .split('\0')
        .filter(|file| !file.is_empty())
        .map(str::to_string)
        .collect();
    if files.iter().any(|file| file == "Cargo.toml") {
        Ok(files)
    } else {
        Err("git does not track this crate's files here".to_string())
    }
}

pub fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}
