use std::path::Path;

const SUPPORT: &str = "as-wallpaper runs on Windows 10 (22H2) and Windows 11, on Linux desktops \
                       with X11 or XWayland, and on macOS.";

#[test]
fn the_readme_holds_the_support_sentence_once() {
    let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"))
        .expect("README.md is readable");
    let lines = readme.lines().filter(|line| *line == SUPPORT).count();
    assert_eq!(
        lines, 1,
        "README.md must hold this sentence on a line of its own, once:\n{SUPPORT}"
    );
}
