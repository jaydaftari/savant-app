fn main() {
    accounts_url();
    tauri_build::build();
}

/// Savant accounts' Neon Auth address (`NEON_AUTH_BASE_URL`, a public client identifier, not a
/// secret): from the environment, else from `.env.local` as `neon deploy` writes it. Builds without
/// it show accounts as unavailable.
fn accounts_url() {
    println!("cargo:rerun-if-env-changed=NEON_AUTH_BASE_URL");
    println!("cargo:rerun-if-changed=../.env.local");
    let url = std::env::var("NEON_AUTH_BASE_URL").ok().or_else(|| {
        std::fs::read_to_string("../.env.local").ok()?.lines().find_map(|line| {
            let value = line.strip_prefix("NEON_AUTH_BASE_URL=")?;
            Some(value.trim().trim_matches('"').to_owned())
        })
    });
    if let Some(url) = url.filter(|u| u.starts_with("https://")) {
        println!("cargo:rustc-env=SAVANT_ACCOUNTS_URL={url}");
    }
}
