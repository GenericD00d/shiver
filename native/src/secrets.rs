//! Sessions and passwords, in the OS keychain or the Android Keystore store, keyed by rail-entry id
//! (never by origin, so two accounts on one server never share one).
//!
//! The stores block (on Linux it is a D-Bus call that may prompt), so callers use the async
//! functions here. Values are `Zeroizing`: wiped when dropped.

use zeroize::Zeroizing;

/// Not the shipping app's service, so the two never read each other's.
const SERVICE: &str = "com.shiver.native";

pub type SecretString = Zeroizing<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Secret {
    Session,
    /// kept, if the user agrees, to sign in again when the session expires
    Password,
}

fn account(kind: Secret, entry: &str) -> String {
    match kind {
        Secret::Session => format!("session:{entry}"),
        Secret::Password => format!("password:{entry}"),
    }
}

#[cfg(not(target_os = "android"))]
use keyring::{Entry, Error};
#[cfg(target_os = "android")]
use keyring_core::{Entry, Error};

fn entry(kind: Secret, id: &str) -> Result<Entry, Error> {
    Entry::new(SERVICE, &account(kind, id))
}

/// Opens the Android store. Before this, every read and write fails, loudly.
#[cfg(target_os = "android")]
pub fn open_store() -> Result<(), String> {
    let store = android_native_keyring_store::Store::new().map_err(|error| error.to_string())?;

    keyring_core::set_default_store(store);

    Ok(())
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// A failure is logged and reads as absent.
pub async fn read(kind: Secret, id: &str) -> Option<SecretString> {
    let owned = id.to_string();

    off_thread(move || match entry(kind, &owned)?.get_password() {
        Ok(value) => Ok(Some(Zeroizing::new(value))),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(error),
    })
    .await
    .unwrap_or_else(|error| {
        log::warn!("could not read a secret for {id}: {error}");

        None
    })
}

pub async fn store(kind: Secret, id: &str, value: SecretString) -> Result<(), String> {
    let id = id.to_string();

    off_thread(move || entry(kind, &id)?.set_password(&value)).await
}

pub async fn forget(kind: Secret, id: &str) -> Result<(), String> {
    let id = id.to_string();

    off_thread(move || match entry(kind, &id)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(error) => Err(error),
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_keyed_by_entry_and_kind() {
        assert_eq!(account(Secret::Session, "e1"), "session:e1");
        assert_ne!(account(Secret::Session, "e1"), account(Secret::Password, "e1"));
        assert_ne!(account(Secret::Session, "e1"), account(Secret::Session, "e2"));
    }
}
