//! Stamps the build with its git commit and date for the About page.

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

fn main() {
    let hash = run("git", &["rev-parse", "--short=8", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let date = run("date", &["-u", "+%Y-%m-%d"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=CINDER_GIT_HASH={hash}");
    println!("cargo:rustc-env=CINDER_BUILD_DATE={date}");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
}
