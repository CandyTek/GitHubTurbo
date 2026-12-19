#[cfg(not(target_os = "android"))]
fn main() {
    github_turbo::cli();
}

#[cfg(target_os = "android")]
fn main() {}
