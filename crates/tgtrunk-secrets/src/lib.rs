//! OS keychain `SecretStore` adapter backed by `keyring` plus an in-memory test double.

use tgtrunk_model::{SecretStore, TgTrunkError};

#[cfg(any(test, feature = "test-util"))]
use std::collections::HashMap;
#[cfg(any(test, feature = "test-util"))]
use std::sync::{Arc, Mutex};

/// Canonical secret key name for the Telegram API ID.
pub const KEY_API_ID: &str = "api_id";
/// Canonical secret key name for the Telegram API hash.
pub const KEY_API_HASH: &str = "api_hash";
/// Canonical secret key name for the local `TDLib` database encryption key.
pub const KEY_TDLIB_DB_KEY: &str = "tdlib_db_key";

/// OS keychain-backed [`SecretStore`] using `keyring` on desktop targets.
/// Callers must serialize concurrent access to the same key.
#[derive(Debug, Clone)]
pub struct KeyringSecretStore {
    service: String,
}

impl KeyringSecretStore {
    /// Creates a store scoped to `service` without accessing the OS keychain yet.
    pub fn new(service: &str) -> Self {
        Self {
            service: service.to_owned(),
        }
    }

    fn open_entry(&self, key: &str) -> Result<keyring::Entry, TgTrunkError> {
        #[cfg(target_os = "windows")]
        let operation = "open Windows Credential Manager entry";

        #[cfg(target_os = "macos")]
        let operation = "open macOS Keychain entry";

        #[cfg(target_os = "linux")]
        let operation = "open Linux Secret Service entry";

        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            // Uses keyring v4's `v1` default native store for the target desktop OS.
            keyring::Entry::new(&self.service, key).map_err(|err| match err {
                keyring::Error::NoDefaultStore => {
                    let status_err = keyring::Entry::store_status().as_ref().err();
                    map_no_default_store_error(operation, key, status_err)
                }
                other => map_keyring_error(operation, key, other),
            })
        }

        #[cfg(any(
            target_os = "android",
            target_os = "ios",
            not(any(
                target_os = "windows",
                target_os = "macos",
                target_os = "linux",
                target_os = "android",
                target_os = "ios"
            ))
        ))]
        {
            // M4+: Android Keystore and iOS Keychain adapters.
            let _ = (&self.service, key);
            Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "OS keychain secrets storage",
            })
        }
    }
}

impl SecretStore for KeyringSecretStore {
    fn get(&self, key: &str) -> Result<Option<String>, TgTrunkError> {
        let entry = self.open_entry(key)?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_keyring_error("read secret", key, err)),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), TgTrunkError> {
        let entry = self.open_entry(key)?;
        entry
            .set_password(value)
            .map_err(|err| map_keyring_error("store secret", key, err))
    }

    fn delete(&self, key: &str) -> Result<(), TgTrunkError> {
        let entry = self.open_entry(key)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error("delete secret", key, err)),
        }
    }
}

fn describe_keyring_error(err: &keyring::Error) -> String {
    // Drop raw secret payloads on encoding/format errors and never format entry lists.
    match err {
        keyring::Error::NoStorageAccess(source) => format!("storage access denied ({source})"),
        keyring::Error::PlatformFailure(source) => format!("platform failure ({source})"),
        keyring::Error::BadEncoding(_) => "stored secret is not valid UTF-8".to_owned(),
        keyring::Error::BadDataFormat(_, source) => {
            format!("stored secret is malformed ({source})")
        }
        keyring::Error::BadStoreFormat(reason) => format!("store format error ({reason})"),
        keyring::Error::TooLong(attr, limit) => {
            format!("attribute '{attr}' exceeds platform limit ({limit})")
        }
        keyring::Error::Invalid(attr, reason) => format!("invalid attribute '{attr}' ({reason})"),
        keyring::Error::Ambiguous(items) => format!("matched {} credentials", items.len()),
        keyring::Error::NoDefaultStore => "default credential store unavailable".to_owned(),
        keyring::Error::NotSupportedByStore(reason) => format!("unsupported by store ({reason})"),
        keyring::Error::NoEntry => "entry not found".to_owned(),
        _ => "unexpected keyring error".to_owned(),
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "used directly in Result::map_err callbacks"
)]
fn map_keyring_error(operation: &str, key: &str, err: keyring::Error) -> TgTrunkError {
    TgTrunkError::SecretStore(format!(
        "{operation} failed for key '{key}': {}",
        describe_keyring_error(&err)
    ))
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn map_no_default_store_error(
    operation: &str,
    key: &str,
    init_err: Option<&keyring::Error>,
) -> TgTrunkError {
    let detail = match init_err {
        Some(source) => format!(
            "default credential store unavailable ({})",
            describe_keyring_error(source)
        ),
        None => "default credential store unavailable".to_owned(),
    };
    TgTrunkError::SecretStore(format!("{operation} failed for key '{key}': {detail}"))
}

/// Loads `tdlib_db_key` from `store`, or generates and stores 32 OS-random bytes as 64 lowercase hex chars.
/// Callers must serialize first-time initialization to avoid generating competing keys.
pub fn get_or_create_tdlib_db_key(store: &dyn SecretStore) -> Result<String, TgTrunkError> {
    if let Some(existing) = store.get(KEY_TDLIB_DB_KEY)? {
        if existing.is_empty() {
            return Err(TgTrunkError::SecretStore(
                "stored 'tdlib_db_key' is empty".to_owned(),
            ));
        }
        return Ok(existing);
    }

    let mut key_bytes = [0u8; 32];
    getrandom::fill(&mut key_bytes).map_err(|err| {
        TgTrunkError::SecretStore(format!("failed to generate random tdlib_db_key: {err}"))
    })?;
    let key_hex = hex::encode(key_bytes);
    store.set(KEY_TDLIB_DB_KEY, &key_hex)?;
    Ok(key_hex)
}

/// In-memory [`SecretStore`] test double that never touches the host OS keychain.
#[cfg(any(test, feature = "test-util"))]
#[derive(Clone, Default)]
pub struct InMemorySecretStore {
    entries: Arc<Mutex<HashMap<String, String>>>,
}

#[cfg(any(test, feature = "test-util"))]
impl InMemorySecretStore {
    /// Creates an empty in-memory secret store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_entries(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, String>>, TgTrunkError> {
        self.entries.lock().map_err(|_| {
            TgTrunkError::SecretStore("in-memory secret store lock poisoned".to_owned())
        })
    }
}

#[cfg(any(test, feature = "test-util"))]
impl std::fmt::Debug for InMemorySecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print stored values in Debug output.
        match self.entries.lock() {
            Ok(guard) => f
                .debug_struct("InMemorySecretStore")
                .field("key_count", &guard.len())
                .finish(),
            Err(_) => f
                .debug_struct("InMemorySecretStore")
                .field("entries", &"<poisoned>")
                .finish(),
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl SecretStore for InMemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<String>, TgTrunkError> {
        Ok(self.lock_entries()?.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), TgTrunkError> {
        self.lock_entries()?
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), TgTrunkError> {
        self.lock_entries()?.remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn secret_store_round_trips_and_deletes_keys() {
        let store = InMemorySecretStore::new();

        assert_eq!(store.get(KEY_API_ID).expect("missing get"), None);
        assert_eq!(store.get(KEY_API_HASH).expect("missing get"), None);
        assert_eq!(store.get(KEY_TDLIB_DB_KEY).expect("missing get"), None);

        store.set(KEY_API_ID, "12345").expect("set api_id");
        store
            .set(KEY_API_HASH, "initial-hash")
            .expect("set api_hash");
        assert_eq!(
            store.get(KEY_API_ID).expect("get api_id"),
            Some("12345".to_owned())
        );
        assert_eq!(
            store.get(KEY_API_HASH).expect("get api_hash"),
            Some("initial-hash".to_owned())
        );

        store
            .set(KEY_API_HASH, "updated-hash")
            .expect("overwrite api_hash");
        assert_eq!(
            store.get(KEY_API_HASH).expect("get updated api_hash"),
            Some("updated-hash".to_owned())
        );

        store.delete(KEY_API_ID).expect("delete api_id");
        assert_eq!(store.get(KEY_API_ID).expect("get deleted api_id"), None);

        store
            .delete(KEY_API_ID)
            .expect("deleting missing key is idempotent");
    }

    #[test]
    fn generate_or_load_db_key_is_stable_32_byte_hex() {
        let store = InMemorySecretStore::new();

        let first = get_or_create_tdlib_db_key(&store).expect("create db key");
        assert_eq!(first.len(), 64);
        assert!(
            first
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "expected lowercase hex key"
        );
        assert_eq!(hex::decode(&first).expect("valid hex").len(), 32);

        let second = get_or_create_tdlib_db_key(&store).expect("reload db key");
        assert_eq!(second, first);
        assert_eq!(
            store.get(KEY_TDLIB_DB_KEY).expect("read stored key"),
            Some(first)
        );

        let seeded_store = InMemorySecretStore::new();
        let existing = "ab".repeat(32);
        seeded_store
            .set(KEY_TDLIB_DB_KEY, &existing)
            .expect("seed existing key");
        assert_eq!(
            get_or_create_tdlib_db_key(&seeded_store).expect("preserve existing key"),
            existing
        );

        let empty_store = InMemorySecretStore::new();
        empty_store
            .set(KEY_TDLIB_DB_KEY, "")
            .expect("seed empty key");
        let err = get_or_create_tdlib_db_key(&empty_store).expect_err("empty key must fail");
        assert!(matches!(err, TgTrunkError::SecretStore(_)));
        assert_eq!(
            empty_store.get(KEY_TDLIB_DB_KEY).expect("read empty key"),
            Some(String::new()),
            "empty stored key must not be overwritten"
        );
    }

    #[test]
    fn keyring_error_mapping_preserves_context_without_leaking_secret() {
        let secret_sentinel = "super-secret-value-never-log";
        let cases = [
            (
                keyring::Error::NoStorageAccess(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "locked",
                ))),
                "storage access denied",
            ),
            (
                keyring::Error::PlatformFailure(Box::new(io::Error::other("backend down"))),
                "platform failure",
            ),
            (
                keyring::Error::BadEncoding(secret_sentinel.as_bytes().to_vec()),
                "not valid UTF-8",
            ),
            (
                keyring::Error::BadDataFormat(
                    secret_sentinel.as_bytes().to_vec(),
                    Box::new(io::Error::new(io::ErrorKind::InvalidData, "corrupt")),
                ),
                "malformed",
            ),
            (
                keyring::Error::BadStoreFormat("bad header".to_owned()),
                "store format error",
            ),
            (
                keyring::Error::TooLong("password".to_owned(), 256),
                "exceeds platform limit",
            ),
            (
                keyring::Error::Invalid("service".to_owned(), "empty".to_owned()),
                "invalid attribute",
            ),
            (
                keyring::Error::Ambiguous(Vec::new()),
                "matched 0 credentials",
            ),
            (keyring::Error::NoDefaultStore, "default credential store"),
            (
                keyring::Error::NotSupportedByStore("read-only".to_owned()),
                "unsupported by store",
            ),
            (keyring::Error::NoEntry, "entry not found"),
        ];

        for (err, expected_fragment) in cases {
            let mapped = map_keyring_error("read secret", KEY_API_HASH, err);
            let TgTrunkError::SecretStore(msg) = mapped else {
                panic!("expected TgTrunkError::SecretStore, got {mapped:?}");
            };
            assert!(msg.contains("read secret"), "missing operation in {msg:?}");
            assert!(msg.contains(KEY_API_HASH), "missing key in {msg:?}");
            assert!(
                msg.contains(expected_fragment),
                "expected {expected_fragment:?} in {msg:?}"
            );
            assert!(
                !msg.contains(secret_sentinel),
                "secret value leaked into error message: {msg:?}"
            );
        }
    }

    #[test]
    fn in_memory_secret_store_debug_redacts_secret_values() {
        let store = InMemorySecretStore::new();
        let secret_sentinel = "top-secret-api-hash-98765";
        store
            .set(KEY_API_HASH, secret_sentinel)
            .expect("set secret");

        let rendered = format!("{store:?}");
        assert!(
            !rendered.contains(secret_sentinel),
            "Debug output leaked secret value: {rendered}"
        );
    }

    #[test]
    fn no_default_store_error_includes_store_status_detail() {
        let init_err =
            keyring::Error::PlatformFailure(Box::new(io::Error::other("dbus daemon missing")));
        let with_source = map_no_default_store_error(
            "open Linux Secret Service entry",
            KEY_API_ID,
            Some(&init_err),
        );
        let TgTrunkError::SecretStore(msg) = with_source else {
            panic!("expected TgTrunkError::SecretStore");
        };
        assert!(msg.contains("open Linux Secret Service entry"));
        assert!(msg.contains(KEY_API_ID));
        assert!(msg.contains("default credential store unavailable"));
        assert!(msg.contains("dbus daemon missing"));

        let without_source =
            map_no_default_store_error("open Windows Credential Manager entry", KEY_API_ID, None);
        let TgTrunkError::SecretStore(fallback) = without_source else {
            panic!("expected TgTrunkError::SecretStore");
        };
        assert!(fallback.contains("default credential store unavailable"));
        assert!(!fallback.contains("()"));
    }

    #[test]
    fn keyring_secret_store_debug_includes_service_name() {
        let store = KeyringSecretStore::new("tgtrunk-unit-test-service");
        let rendered = format!("{store:?}");
        assert!(rendered.contains("tgtrunk-unit-test-service"));
    }
}
