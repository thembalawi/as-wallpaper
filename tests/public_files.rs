mod common;

use std::path::Path;

use common::{is_word, tracked_files};

const PAGES: [&str; 4] = [
    "README.md",
    "CHANGELOG.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
];

const FORMS: &str = ".github/ISSUE_TEMPLATE/";

const SUPPORT: &str = "as-wallpaper runs on Windows 10 (22H2) and Windows 11, on Linux desktops \
                       with X11 or XWayland, and on macOS.";

#[derive(Clone, Copy)]
enum Edge {
    Start,
    Both,
    Anywhere,
}

struct Pattern {
    text: &'static str,
    edge: Edge,
    any_case: bool,
}

const fn pattern(text: &'static str, edge: Edge) -> Pattern {
    Pattern {
        text,
        edge,
        any_case: true,
    }
}

const PATTERNS: [Pattern; 21] = [
    pattern("xvfb", Edge::Start),
    pattern("headless", Edge::Both),
    pattern("lab", Edge::Both),
    Pattern {
        text: "WSL",
        edge: Edge::Start,
        any_case: false,
    },
    pattern("xephyr", Edge::Start),
    pattern("not exercised", Edge::Anywhere),
    pattern("not tried", Edge::Anywhere),
    pattern("unverified", Edge::Both),
    pattern("invisible", Edge::Both),
    pattern("virtual display", Edge::Anywhere),
    pattern("virtual screen", Edge::Anywhere),
    pattern("virtual desktop", Edge::Anywhere),
    pattern("without a mac", Edge::Anywhere),
    pattern("without a device", Edge::Anywhere),
    pattern("without a desktop", Edge::Anywhere),
    pattern("without a real mac", Edge::Anywhere),
    pattern("without a real device", Edge::Anywhere),
    pattern("without a real desktop", Edge::Anywhere),
    pattern("cross-compil", Edge::Start),
    pattern("/mnt/", Edge::Anywhere),
    pattern("blind", Edge::Both),
];

fn collapsed(source: &str) -> (Vec<u8>, Vec<usize>) {
    let mut bytes = Vec::with_capacity(source.len());
    let mut lines = Vec::with_capacity(source.len());
    let mut line = 1;
    for &byte in source.as_bytes() {
        if byte.is_ascii_whitespace() {
            if bytes.last() != Some(&b' ') {
                bytes.push(b' ');
                lines.push(line);
            }
        } else {
            bytes.push(byte);
            lines.push(line);
        }
        if byte == b'\n' {
            line += 1;
        }
    }
    (bytes, lines)
}

fn matches_at(bytes: &[u8], at: usize, pattern: &Pattern) -> bool {
    let needle = pattern.text.as_bytes();
    let Some(window) = bytes.get(at..at + needle.len()) else {
        return false;
    };
    let same = if pattern.any_case {
        window.eq_ignore_ascii_case(needle)
    } else {
        window == needle
    };
    if !same {
        return false;
    }
    let open = at == 0 || !is_word(bytes[at - 1]);
    let close = bytes
        .get(at + needle.len())
        .is_none_or(|&byte| !is_word(byte));
    match pattern.edge {
        Edge::Start => open,
        Edge::Both => open && close,
        Edge::Anywhere => true,
    }
}

fn test_setup_words(path: &str, source: &str) -> Vec<String> {
    let (bytes, lines) = collapsed(source);
    let mut hits = Vec::new();
    for at in 0..bytes.len() {
        for pattern in &PATTERNS {
            if matches_at(&bytes, at, pattern) {
                let found = String::from_utf8_lossy(&bytes[at..at + pattern.text.len()]);
                hits.push(format!("{path}:{}: {found}", lines[at]));
            }
        }
    }
    hits
}

fn is_public(path: &str) -> bool {
    PAGES.contains(&path) || path.starts_with(FORMS)
}

#[test]
fn no_public_file_says_how_the_code_is_tested() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = match tracked_files(root) {
        Ok(files) => files,
        Err(reason) => {
            eprintln!("public file scan skipped: {reason}");
            return;
        }
    };
    let public: Vec<&String> = files.iter().filter(|file| is_public(file)).collect();
    for page in ["README.md", "CHANGELOG.md", "CONTRIBUTING.md"] {
        assert!(
            public.iter().any(|file| file.as_str() == page),
            "{page} is not among the scanned public files"
        );
    }
    assert!(
        public.iter().any(|file| file.starts_with(FORMS)),
        "no issue form is among the scanned public files"
    );
    let mut hits = Vec::new();
    for file in public {
        if let Ok(source) = std::fs::read_to_string(root.join(file)) {
            hits.extend(test_setup_words(file, &source));
        }
    }
    assert!(
        hits.is_empty(),
        "public files that say how the code is tested:\n{}",
        hits.join("\n")
    );
}

#[test]
fn the_scanner_finds_each_test_setup_word_and_nowhere_else() {
    let fixture = [
        "Runs under xvfb-run and Xvfb.",
        "A headless browser in the lab, through WSL.",
        "An invisible window on a virtual",
        "display, a Virtual Screen and a virtual desktop.",
        "Built without a Mac, without a real device, without a desktop.",
        "Cross-compiled; we cross-compile at /mnt/d/repo, blind.",
        "Checked on Xephyr.",
        "The path was not exercised.",
        "The path was not tried.",
        "The path is unverified.",
        "Checked on WSLg.",
    ]
    .join("\n");
    assert_eq!(
        test_setup_words("a.md", &fixture),
        [
            "a.md:1: xvfb",
            "a.md:1: Xvfb",
            "a.md:2: headless",
            "a.md:2: lab",
            "a.md:2: WSL",
            "a.md:3: invisible",
            "a.md:3: virtual display",
            "a.md:4: Virtual Screen",
            "a.md:4: virtual desktop",
            "a.md:5: without a Mac",
            "a.md:5: without a real device",
            "a.md:5: without a desktop",
            "a.md:6: Cross-compil",
            "a.md:6: cross-compil",
            "a.md:6: /mnt/",
            "a.md:6: blind",
            "a.md:7: Xephyr",
            "a.md:8: not exercised",
            "a.md:9: not tried",
            "a.md:10: unverified",
            "a.md:11: WSL",
        ]
    );
}

#[test]
fn a_word_that_only_contains_a_test_setup_word_is_not_one() {
    let source = "A label, labs, a collab, wsl, the Blinds, a visible window, \
                  virtual-screen bounds, a virtual machine, without a doubt, \
                  a mountain at /mnt and a nonxvfb name.\n";
    assert!(test_setup_words("a.md", source).is_empty());
}

#[test]
fn the_readme_holds_the_approved_support_sentence_once() {
    let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"))
        .expect("README.md is readable");
    let lines = readme.lines().filter(|line| *line == SUPPORT).count();
    assert_eq!(
        lines, 1,
        "README.md must hold this sentence on a line of its own, once:\n{SUPPORT}"
    );
}

#[test]
fn the_public_files_are_the_pages_and_the_issue_forms() {
    assert!(is_public("README.md"));
    assert!(is_public("SECURITY.md"));
    assert!(is_public(".github/ISSUE_TEMPLATE/bug_report.yml"));
    assert!(!is_public("CLAUDE.md"));
    assert!(!is_public(".github/workflows/ci.yml"));
    assert!(!is_public(".claude/settings.json"));
}
