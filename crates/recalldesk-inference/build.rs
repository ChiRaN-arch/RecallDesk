fn main() {
    let profile = std::env::var("PROFILE").unwrap_or_default();
    println!("cargo:rustc-env=RECALLDESK_INFERENCE_BUILD_PROFILE={profile}");
}
