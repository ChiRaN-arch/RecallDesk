fn main() {
    // Only Cargo's exact development profile may select local synthetic workers.
    let profile = std::env::var("PROFILE").unwrap_or_default();
    println!("cargo:rustc-env=RECALLDESK_WORKER_BUILD_PROFILE={profile}");
}
