use std::{
    env,
    sync::{Arc, OnceLock},
};

use anyhow::{Context, Result, bail};

// Credential references address existing entries under this service name.
const SERVICE: &str = "harness-provider";

pub fn resolve(reference: &str) -> Result<String> {
    if let Some(variable) = reference.strip_prefix("env:") {
        return env::var(variable)
            .with_context(|| format!("credential environment variable {variable} is unavailable"));
    }
    if let Some(name) = reference.strip_prefix("keyring:") {
        return entry(name)?.get_password().with_context(|| {
            format!("OS credential {name:?} is unavailable. Set it during setup or use an environment reference")
        });
    }
    bail!("unrecognized credential reference")
}

pub fn save(name: &str, secret: &str) -> Result<()> {
    entry(name)?
        .set_password(secret)
        .context("save key to the OS credential store")
}

fn entry(name: &str) -> Result<keyring_core::Entry> {
    static STORE: OnceLock<keyring_core::Result<Arc<keyring_core::CredentialStore>>> =
        OnceLock::new();
    let store = STORE
        .get_or_init(native_store)
        .as_ref()
        .map_err(|error| anyhow::anyhow!("persistent OS credential store unavailable: {error}"))?;
    keyring_core::Entry::new_in_store(store, SERVICE, name).context("open OS credential")
}

fn native_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    #[cfg(target_os = "linux")]
    return dbus_secret_service_keyring_store::Store::new().map(|store| store as Arc<_>);
    #[cfg(target_os = "macos")]
    return apple_native_keyring_store::keychain::Store::new().map(|store| store as Arc<_>);
    #[cfg(target_os = "windows")]
    return windows_native_keyring_store::Store::new().map(|store| store as Arc<_>);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    Err(keyring_core::Error::NoDefaultStore)
}
