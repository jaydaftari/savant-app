//! Savant accounts against the real Neon Auth branch. Runs only when `NEON_AUTH_BASE_URL` is set
//! (`set -a; . apps/desktop/.env.local; cargo test -p savant-sync --test account`); each run signs
//! up a new `@example.com` user.

use savant_sync::account::Account;
use savant_sync::secrets::{MemoryStore, SecretStore};

#[tokio::test]
async fn sign_up_log_in_session_and_log_out_against_neon() {
    let Ok(base) = std::env::var("NEON_AUTH_BASE_URL") else {
        eprintln!("NEON_AUTH_BASE_URL not set; skipping");
        return;
    };
    let secrets = MemoryStore::default();
    let account = Account::new(&secrets, &base).expect("account test");
    let email = format!("savant-test-{}@example.com", std::process::id() as u64 * 1000 + rand::random::<u16>() as u64);
    let password = "Test-password-123!";

    let user = account.sign_up("Savant Test", &email, password).await.expect("account test");
    assert_eq!(user.email, email);
    assert!(secrets.get("account:session").expect("account test").is_some(), "sign-up keeps the session");
    assert_eq!(
        account.status().await.expect("account test").user.as_ref().map(|u| u.email.as_str()),
        Some(email.as_str())
    );

    let again = account.sign_up("Savant Test", &email, password).await.expect_err("should be refused").to_string();
    assert!(again.to_lowercase().contains("exist"), "{again}");

    account.sign_out().await.expect("account test");
    assert!(account.status().await.expect("account test").user.is_none());

    let wrong = account.sign_in(&email, "not-the-password").await.expect_err("should be refused").to_string();
    assert_eq!(wrong, "Invalid email or password");
    assert!(account.status().await.expect("account test").user.is_none());

    let user = account.sign_in(&email, password).await.expect("account test");
    assert_eq!(user.name, "Savant Test");
    let saved = secrets.get("account:session").expect("account test").expect("account test");
    assert_eq!(account.status().await.expect("account test").user.map(|u| u.id), Some(user.id));

    // Logging out ends the session with Neon, not only here.
    account.sign_out().await.expect("account test");
    secrets.set("account:session", &saved).expect("account test");
    assert!(account.status().await.expect("account test").user.is_none(), "the old session no longer works");
    assert!(secrets.get("account:session").expect("account test").is_none(), "a dead session is forgotten");
}
