//! The one rustls crypto provider every TLS client in the app runs on: aws-lc-rs, whose default
//! key exchange offers the hybrid post-quantum X25519MLKEM768 first and falls back to classical
//! groups for servers without it. Libraries that build their own `ClientConfig` (tiberius, ureq,
//! the updater's reqwest) take the process default, so `install` must run before any of them
//! connects. The updater installs `ring` as the default when none is set, and with both
//! providers built rustls panics on a default it cannot choose, which is why `run` calls
//! `install` first.

use rustls::crypto::CryptoProvider;
use std::sync::Arc;

pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Installs `provider` as the process default. A second call is a no-op.
pub fn install() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::NamedGroup;

    #[test]
    fn post_quantum_hybrid_is_offered_first() {
        let groups: Vec<NamedGroup> = provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768), "{groups:?}");
    }

    #[test]
    fn install_sets_the_process_default() {
        install();
        install();
        let default = CryptoProvider::get_default().expect("a default provider");
        assert!(default.kx_groups.iter().any(|g| g.name() == NamedGroup::X25519MLKEM768));
    }
}
