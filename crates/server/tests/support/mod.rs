//! The workspace the recorded read fixtures were taken from.
//!
//! `seed` builds it under a folder: `demo/` is a Git repository with tracked,
//! untracked, ignored, binary, large and linked files, and `outside/` sits
//! beside it for links that leave the workspace. The fixtures name the folder
//! `/SEED` and the home directory `/HOME`; tests put the real ones back.
//!
//! To record again, seed a folder with
//! `TERN_SEED_DIR=<dir> cargo test -p tern-server --test reads -- --ignored seed_for_recording`
//! and point the recorder at it.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Text files, by path under the seed folder.
const TEXT: &[(&str, &str)] = &[
    ("demo/.gitignore", "dist/\n*.log\nsecret.env\n.worktrees/\n"),
    ("demo/.ignore", "vendor/\n"),
    ("demo/README.md", "# Demo\n\nSearch fixtures for tern.\n"),
    ("demo/Makefile", "build:\n\tcargo build\n"),
    (
        "demo/src/main.rs",
        "fn main() {\n    println!(\"hello world\");\n}\n",
    ),
    (
        "demo/src/lib.rs",
        "pub mod search;\n\npub fn greet(name: &str) -> String {\n    format!(\"Hello, {name}!\")\n}\n",
    ),
    ("demo/src/search/mod.rs", "pub mod fuzzy;\n"),
    (
        "demo/src/search/fuzzy.rs",
        "/// Scores a fuzzy match.\npub fn score(query: &str, path: &str) -> i32 {\n    // TODO: rank by word boundaries\n    let hello = query.len();\n    hello as i32 + path.len() as i32\n}\n",
    ),
    (
        "demo/src/components/Button.tsx",
        "export function Button() {\n  return <button>Hello</button>;\n}\n",
    ),
    (
        "demo/src/components/button.css",
        ".button { color: red; }\n",
    ),
    (
        "demo/src/[id]/page.tsx",
        "export default function Page() {\n  return null;\n}\n",
    ),
    (
        "demo/src/unicode.txt",
        "naïve café — hello 세계\r\nsecond line hello\r\n",
    ),
    (
        "demo/docs/guide.md",
        "# Guide\n\nSay hello to the world. HELLO again, hello_world and helloWorld.\n(hello) [hello] hello-there\n",
    ),
    ("demo/docs/한글.md", "# 한글 문서\n\n안녕 hello\n"),
    (
        "demo/assets/icon.svg",
        "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n",
    ),
    ("demo/dist/bundle.js", "console.log('hello');\n"),
    ("demo/app.log", "hello log\n"),
    ("demo/secret.env", "TOKEN=hello\n"),
    ("demo/vendor/lib.js", "// hello vendor\n"),
    ("demo/untracked.txt", "hello untracked\n"),
    ("outside/notes.txt", "outside hello\n"),
];

/// The first bytes of a PNG image.
const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";

/// Builds the workspace under `root` and returns the `demo` folder.
pub fn seed(root: &Path) -> PathBuf {
    for (path, contents) in TEXT {
        write(root, path, contents.as_bytes());
    }
    write(root, "demo/assets/logo.png", PNG);
    write(root, "demo/noext", PNG);
    write(root, "demo/binary.bin", b"hello\0world\n");
    write(root, "demo/latin1.txt", b"caf\xe9 hello\n");
    // Larger than the 1 MiB a read returns, with a multi-byte character
    // across the cut.
    let mut big = "hello big line\n".repeat(69_905).into_bytes();
    big.truncate(1024 * 1024 - 1);
    big.extend_from_slice("é and the rest\n".repeat(1_000).as_bytes());
    write(root, "demo/big.txt", &big);
    let demo = root.join("demo");
    link("src", &demo.join("link-src"));
    link("README.md", &demo.join("link-readme"));
    link("../outside", &demo.join("link-out"));
    link("missing-target", &demo.join("link-dangling"));
    git(&demo, &["init", "-q", "-b", "main"]);
    git(&demo, &["add", "-A", "--", ".", ":!untracked.txt"]);
    git(
        &demo,
        &[
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.com",
            "commit",
            "-q",
            "-m",
            "seed",
        ],
    );
    // A worktree in an ignored folder, as agents make them.
    git(
        &demo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            ".worktrees/feature",
        ],
    );
    write(
        root,
        "demo/.worktrees/feature/only-here/notes.md",
        b"hello\n",
    );
    demo
}

fn write(root: &Path, path: &str, contents: &[u8]) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn link(target: &str, at: &Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}

fn git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", "2026-12-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-12-01T00:00:00Z")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}
