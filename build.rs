use std::process::Command;

fn output(command: &mut Command) -> Option<String> {
    let result = command.output().ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    // Watch the resolved paths too: .git is a file in a linked worktree.
    for name in ["HEAD", "refs/heads", "packed-refs"] {
        if let Some(path) = output(Command::new("git").args(["rev-parse", "--git-path", name])) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let root = output(Command::new("git").args(["rev-parse", "--show-toplevel"]));
    let commit = root
        .filter(|root| Some(root) == std::env::var("CARGO_MANIFEST_DIR").ok().as_ref())
        .and_then(|_| output(Command::new("git").args(["rev-parse", "--short=7", "HEAD"])));
    println!(
        "cargo:rustc-env=REX_BUILD_COMMIT={}",
        commit.as_deref().unwrap_or("unknown")
    );
}
