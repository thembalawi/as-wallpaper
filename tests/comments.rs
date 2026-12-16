mod common;

use std::path::Path;

use common::{is_word, tracked_files};

const SCANNED: [&str; 5] = [".rs", ".yml", ".yaml", ".toml", ".sh"];

const WORDS: [&str; 10] = [
    "owner",
    "ruling",
    "rulings",
    "review",
    "reviews",
    "reviewed",
    "reviewer",
    "reviewers",
    "finding",
    "findings",
];

#[derive(Clone, Copy)]
enum Edge {
    Both,
    Start,
    Anywhere,
    Prose,
}

const PHRASES: [(&str, Edge); 22] = [
    ("without a mac", Edge::Both),
    ("without a real mac", Edge::Both),
    ("without a device", Edge::Both),
    ("without a real device", Edge::Both),
    ("not tried on", Edge::Both),
    ("unverified", Edge::Both),
    ("no mac here", Edge::Both),
    ("never run on", Edge::Both),
    ("not exercised", Edge::Both),
    ("xvfb", Edge::Start),
    ("wsl", Edge::Both),
    ("wslg", Edge::Both),
    ("xephyr", Edge::Both),
    ("invisible", Edge::Both),
    ("cross-compil", Edge::Start),
    ("/mnt/", Edge::Anywhere),
    ("the lab", Edge::Both),
    ("our lab", Edge::Both),
    ("a lab", Edge::Both),
    ("this lab", Edge::Both),
    ("that lab", Edge::Both),
    ("lab measured", Edge::Prose),
];

struct Comment {
    text: String,
    line: usize,
}

fn line_of(source: &str, offset: usize) -> usize {
    source[..offset].matches('\n').count() + 1
}

fn raw_string_len(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 && is_word(bytes[start - 1]) {
        return None;
    }
    let mut cursor = match bytes[start] {
        b'r' => start + 1,
        b'b' | b'c' if bytes.get(start + 1) == Some(&b'r') => start + 2,
        _ => return None,
    };
    let hashes = bytes[cursor..].iter().take_while(|&&b| b == b'#').count();
    cursor += hashes;
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    cursor += 1;
    let mut close = vec![b'"'];
    close.resize(hashes + 1, b'#');
    let end = bytes[cursor..]
        .windows(close.len())
        .position(|window| window == close.as_slice())
        .map_or(bytes.len(), |at| cursor + at + close.len());
    Some(end - start)
}

fn char_literal_len(source: &str, start: usize) -> usize {
    let rest = &source[start + 1..];
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return 1;
    };
    let body = if first == '\\' {
        match chars.next() {
            Some('u') if chars.as_str().starts_with('{') => {
                chars.as_str().find('}').map(|at| 2 + at + 1)
            }
            Some('x') => Some(3),
            Some(other) => Some(1 + other.len_utf8()),
            None => None,
        }
    } else {
        Some(first.len_utf8())
    };
    match body {
        Some(len) if rest.as_bytes().get(len) == Some(&b'\'') => 1 + len + 1,
        _ => 1,
    }
}

fn skip_token(bytes: &[u8], cursor: &mut usize, token: &[u8]) -> bool {
    while bytes.get(*cursor).is_some_and(u8::is_ascii_whitespace) {
        *cursor += 1;
    }
    let found = bytes[*cursor..].starts_with(token);
    if found {
        *cursor += token.len();
    }
    found
}

fn ignore_reason(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !bytes[start..].starts_with(b"#[") {
        return None;
    }
    let mut cursor = start + 2;
    for token in [b"ignore".as_slice(), b"=", b"\""] {
        if !skip_token(bytes, &mut cursor, token) {
            return None;
        }
    }
    let open = cursor;
    while cursor < bytes.len() && bytes[cursor] != b'"' {
        cursor += if bytes[cursor] == b'\\' { 2 } else { 1 };
    }
    Some((open, cursor.min(bytes.len())))
}

fn rust_comments(source: &str) -> Vec<Comment> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied();
        if byte == b'/' && next == Some(b'/') {
            let end = source[index..]
                .find('\n')
                .map_or(source.len(), |at| index + at);
            let raw = source[index..end].trim_end_matches('\r');
            let mut text = &raw[2..];
            if text.starts_with(['/', '!']) {
                text = &text[1..];
            }
            out.push(Comment {
                text: text.trim().to_string(),
                line: line_of(source, index),
            });
            index = end;
        } else if byte == b'/' && next == Some(b'*') {
            let mut depth = 1;
            let mut cursor = index + 2;
            while cursor < bytes.len() && depth > 0 {
                if bytes[cursor..].starts_with(b"/*") {
                    depth += 1;
                    cursor += 2;
                } else if bytes[cursor..].starts_with(b"*/") {
                    depth -= 1;
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
            let inner_end = if depth == 0 { cursor - 2 } else { cursor };
            out.push(Comment {
                text: source[index + 2..inner_end.max(index + 2)]
                    .trim()
                    .to_string(),
                line: line_of(source, index),
            });
            index = cursor;
        } else if let Some((open, close)) = ignore_reason(bytes, index) {
            out.push(Comment {
                text: source[open..close].trim().to_string(),
                line: line_of(source, open),
            });
            index = close + 1;
        } else if let Some(len) = raw_string_len(bytes, index) {
            index += len;
        } else if byte == b'"' {
            let mut cursor = index + 1;
            while cursor < bytes.len() && bytes[cursor] != b'"' {
                cursor += if bytes[cursor] == b'\\' { 2 } else { 1 };
            }
            index = cursor + 1;
        } else if byte == b'\'' {
            index += char_literal_len(source, index);
        } else {
            index += 1;
        }
    }
    out
}

fn hash_comments(source: &str) -> Vec<Comment> {
    let mut out = Vec::new();
    for (number, line) in source.lines().enumerate() {
        let mut quote: Option<char> = None;
        let mut previous: Option<char> = None;
        let mut chars = line.char_indices();
        while let Some((at, ch)) = chars.next() {
            if let Some(open) = quote {
                if ch == '\\' && open == '"' {
                    chars.next();
                } else if ch == open {
                    quote = None;
                }
            } else if ch == '"' || ch == '\'' {
                quote = Some(ch);
            } else if ch == '#' && previous.is_none_or(char::is_whitespace) {
                let text = line[at + 1..].trim();
                if !(number == 0 && text.starts_with('!')) {
                    out.push(Comment {
                        text: text.to_string(),
                        line: number + 1,
                    });
                }
                break;
            }
            previous = Some(ch);
        }
    }
    out
}

fn comments_of(path: &str, source: &str) -> Vec<Comment> {
    if path.ends_with(".rs") {
        rust_comments(source)
    } else if SCANNED.iter().any(|extension| path.ends_with(extension)) {
        hash_comments(source)
    } else {
        Vec::new()
    }
}

fn tokens(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = None;
    for (at, &byte) in bytes.iter().enumerate() {
        match (start, is_word(byte)) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                out.push((from, &text[from..at]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        out.push((from, &text[from..]));
    }
    out
}

fn names_a_unit(token: &str) -> bool {
    let mut chars = token.chars();
    matches!(chars.next(), Some('U' | 'L' | 'S'))
        && !token[1..].is_empty()
        && token[1..].bytes().all(|byte| byte.is_ascii_digit())
}

fn is_meta(text: &str) -> bool {
    let all = tokens(text);
    for (position, &(at, token)) in all.iter().enumerate() {
        let lower = token.to_ascii_lowercase();
        if WORDS.contains(&lower.as_str()) || token == "Claude" || names_a_unit(token) {
            return true;
        }
        if token == "CLAUDE" && text[at + token.len()..].starts_with(".md") {
            let after = text.as_bytes().get(at + token.len() + 3);
            if after.is_none_or(|&byte| !is_word(byte)) {
                return true;
            }
        }
        if lower == "stage" || lower == "stages" {
            let end = at + token.len();
            let digit = all.get(position + 1);
            if text[end..].starts_with(' ')
                && digit.is_some_and(|&(from, word)| {
                    from == end + 1 && word.len() == 1 && word.as_bytes()[0].is_ascii_digit()
                })
            {
                return true;
            }
        }
    }
    false
}

fn squeezed(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn says_how_it_was_tested(text: &str, next: Option<&str>) -> bool {
    let own = squeezed(text);
    let joined = match next {
        Some(next) => format!("{own} {}", squeezed(next)),
        None => own.clone(),
    };
    let bytes = joined.as_bytes();
    PHRASES.iter().any(|&(phrase, edge)| {
        joined.match_indices(phrase).any(|(at, _)| {
            let end = at + phrase.len();
            let open = at == 0 || !is_word(bytes[at - 1]);
            let close = bytes.get(end).is_none_or(|&byte| !is_word(byte));
            let after_prose = at == 0 || !matches!(bytes[at - 1], b':' | b'/' | b'`');
            at < own.len()
                && match edge {
                    Edge::Both => open && close,
                    Edge::Start => open,
                    Edge::Anywhere => true,
                    Edge::Prose => open && close && after_prose,
                }
        })
    })
}

fn meta_comments(path: &str, source: &str) -> Vec<String> {
    let comments = comments_of(path, source);
    comments
        .iter()
        .enumerate()
        .filter(|&(position, comment)| {
            let next = comments
                .get(position + 1)
                .filter(|next| next.line == comment.line + 1)
                .map(|next| next.text.as_str());
            is_meta(&comment.text) || says_how_it_was_tested(&comment.text, next)
        })
        .map(|(_, comment)| {
            let first = comment.text.lines().next().unwrap_or_default();
            format!("{path}:{}: {first}", comment.line)
        })
        .collect()
}

#[test]
fn no_comment_in_a_tracked_file_names_the_owner_a_ruling_a_review_or_a_work_unit() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = match tracked_files(root) {
        Ok(files) => files,
        Err(reason) => {
            eprintln!("comment scan skipped: {reason}");
            return;
        }
    };
    let scanned: Vec<&String> = files
        .iter()
        .filter(|file| SCANNED.iter().any(|extension| file.ends_with(extension)))
        .collect();
    assert!(scanned.iter().any(|file| file.as_str() == "src/lib.rs"));
    assert!(scanned
        .iter()
        .any(|file| file.as_str() == ".github/workflows/release.yml"));
    let mut hits = Vec::new();
    for file in scanned {
        if let Ok(source) = std::fs::read_to_string(root.join(file)) {
            hits.extend(meta_comments(file, &source));
        }
    }
    assert!(
        hits.is_empty(),
        "comments with meta words:\n{}",
        hits.join("\n")
    );
}

#[test]
fn the_scanner_finds_a_meta_word_in_each_comment_style_and_nowhere_else() {
    let rust = [
        r##"let a = "// owner"; // see CLAUDE.md"##,
        r##"let b = r#"// a ruling"#; let c = '"'; /// stage 2 only"##,
        "//! Claude wrote this",
        "let lifetime: &'a str = x; // owner of the data",
        "/* a /* nested */ finding */",
        "let ok = 1; // SAFETY: the pointer is valid",
        r##"let bytes = b"// owner"; let quote = '\''; let raw = br#"// review"#;"##,
        "let name = as_wallpaper_owner; // fine",
    ]
    .join("\n");
    assert_eq!(
        meta_comments("a.rs", &rust),
        [
            "a.rs:1: see CLAUDE.md",
            "a.rs:2: stage 2 only",
            "a.rs:3: Claude wrote this",
            "a.rs:4: owner of the data",
            "a.rs:5: a /* nested */ finding",
        ]
    );
    let workflow = [
        "# the owner's click",
        "name: Release # U4",
        r##"run: echo "# owner" # reviewed by hand"##,
        "url: https://example.com/#owner",
        "#!/bin/sh",
    ]
    .join("\n");
    assert_eq!(
        meta_comments("a.yml", &workflow),
        [
            "a.yml:1: the owner's click",
            "a.yml:2: U4",
            "a.yml:3: reviewed by hand",
        ]
    );
    assert_eq!(
        meta_comments("a.toml", "version = \"1\" # L3 only\n"),
        ["a.toml:1: L3 only"]
    );
    assert_eq!(
        meta_comments("a.sh", "#!/bin/sh\necho '# owner' # a ruling\n"),
        ["a.sh:2: a ruling"]
    );
    assert!(meta_comments("a.md", "<!-- the owner -->").is_empty());
}

#[test]
fn a_word_that_only_contains_a_meta_word_is_not_one() {
    let source = "// the previewer finds a stage, a source U and S5x, an unowned file\n";
    assert!(meta_comments("a.rs", source).is_empty());
    assert!(meta_comments("a.rs", "// stage 10 and stage x\n").is_empty());
    assert!(meta_comments("a.rs", "// CLAUDE.mdx\n").is_empty());
}

#[test]
fn a_comment_that_says_how_the_code_was_tested_is_found_also_across_lines() {
    let source = [
        "//! Not tried on a Mac: a claim",
        "//! Built without a",
        "//! Mac, as a fact",
        "// Unverified claim",
        "// no Mac here",
        "// it was never run on a device",
        "let a = 1; // without a real device",
        "// it is verified, an unverifiedness, a mac here, run on a Mac",
    ]
    .join("\n");
    assert_eq!(
        meta_comments("a.rs", &source),
        [
            "a.rs:1: Not tried on a Mac: a claim",
            "a.rs:2: Built without a",
            "a.rs:4: Unverified claim",
            "a.rs:5: no Mac here",
            "a.rs:6: it was never run on a device",
            "a.rs:7: without a real device",
        ]
    );
    assert_eq!(
        meta_comments("a.yml", "# not tried on a runner\nrun: x # unverified\n"),
        ["a.yml:1: not tried on a runner", "a.yml:2: unverified"]
    );
    assert!(meta_comments("a.rs", "// without a doubt, a device or a Mac\n").is_empty());
}

#[test]
fn a_comment_or_ignore_reason_that_names_the_test_setup_is_found() {
    let source = [
        "// runs under Xvfb on :9",
        "// xvfb-run starts it",
        "/// WSL networking hangs here",
        "// under WSLg the socket moves",
        "// never Xephyr windows",
        "// an invisible display",
        "// cross-compiled for the other targets",
        "// from /mnt/d/repo",
        "// the net is not exercised there",
        "// which the lab measured",
        "// run in our lab",
        "// as lab measured",
        r##"#[ignore = "creates a window: run in the lab"]"##,
        r##"#[ignore = "creates a window: set A_LAB=1 under an X display"]"##,
        r##"#[ignore = "under wsl.exe"] fn f() {}"##,
    ]
    .join("\n");
    assert_eq!(
        meta_comments("a.rs", &source),
        [
            "a.rs:1: runs under Xvfb on :9",
            "a.rs:2: xvfb-run starts it",
            "a.rs:3: WSL networking hangs here",
            "a.rs:4: under WSLg the socket moves",
            "a.rs:5: never Xephyr windows",
            "a.rs:6: an invisible display",
            "a.rs:7: cross-compiled for the other targets",
            "a.rs:8: from /mnt/d/repo",
            "a.rs:9: the net is not exercised there",
            "a.rs:10: which the lab measured",
            "a.rs:11: run in our lab",
            "a.rs:12: as lab measured",
            "a.rs:13: creates a window: run in the lab",
            "a.rs:15: under wsl.exe",
        ]
    );
    assert_eq!(
        meta_comments("a.sh", "# Xvfb only\nXvfb :9 & # in the lab\n"),
        ["a.sh:1: Xvfb only", "a.sh:2: in the lab"]
    );
}

#[test]
fn an_identifier_that_holds_a_setup_word_is_not_one() {
    let source = [
        "// see tools/lab/run.sh and `mod lab`",
        "// gtk::lab runs with LAB_DESKTOP=none and AS_WALLPAPER_LAB=1; gtk::lab measured it",
        "// the `lab` module, the label, the labels, a collab, the labs",
        "// is_wsl, a visible window, the mountain at /mnt",
        r##"#[ignore = "toggles the desktop icons"]"##,
        r##"let s = "the lab under Xvfb"; // fine"##,
        "fn lab() {} // fine",
        "let ignore = 1; // fine",
    ]
    .join("\n");
    assert!(meta_comments("a.rs", &source).is_empty());
    assert!(meta_comments("a.sh", "export LAB_WM=openbox # lab_window\n").is_empty());
}

#[test]
fn a_missing_git_checkout_is_skipped_not_failed() {
    let scratch = std::env::temp_dir().join("as-wallpaper-comments-no-git");
    std::fs::create_dir_all(&scratch).unwrap();
    assert!(tracked_files(&scratch).is_err());
}
