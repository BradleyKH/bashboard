//! TLS for the server engines (docs/design/database.md section 3.36): which mode a connection
//! runs in, and the rustls client configuration for it.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};

use super::{Tls, TlsMode};

/// A connection's TLS: its effective mode and, unless TLS is off, the client configuration.
/// For `Prefer` the engine falls back to plain when the server refuses TLS (tokio-postgres does
/// this itself for `SslMode::Prefer`).
pub struct TlsSetup {
    pub mode: TlsMode,
    pub config: Option<Arc<ClientConfig>>,
}

/// Whether `host` names this machine. Matches the connection dialog's rule
/// (`isLoopback` in connectionsModel.ts), so defaults agree on both sides.
pub fn is_loopback(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "localhost" || h == "::1" || h == "[::1]" || h.starts_with("127.")
}

/// The mode a connection runs in. With no mode set, loopback prefers TLS and everything else
/// verifies. `trustServerCertificate` turns any mode but `disable` into `require`.
pub fn effective_mode(tls: Option<&Tls>, host: &str) -> TlsMode {
    let mode = tls.and_then(|t| t.mode).unwrap_or(if is_loopback(host) {
        TlsMode::Prefer
    } else {
        TlsMode::Verify
    });
    let trust = tls.is_some_and(|t| t.trust_server_certificate);
    match mode {
        TlsMode::Disable => TlsMode::Disable,
        _ if trust => TlsMode::Require,
        other => other,
    }
}

/// Builds the TLS setup for a connection to `host`. Fails only for `verify` when the CA file
/// cannot be read or holds no certificate, or the platform verifier cannot start.
pub fn setup(tls: Option<&Tls>, host: &str) -> Result<TlsSetup, String> {
    let mode = effective_mode(tls, host);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier: Arc<dyn ServerCertVerifier> = match mode {
        TlsMode::Disable => return Ok(TlsSetup { mode, config: None }),
        TlsMode::Prefer | TlsMode::Require => Arc::new(NoVerification(provider.clone())),
        TlsMode::Verify => {
            let ca_file = tls
                .and_then(|t| t.ca_file.as_deref())
                .map(str::trim)
                .filter(|f| !f.is_empty());
            let verifier = match ca_file {
                Some(path) => rustls_platform_verifier::Verifier::new_with_extra_roots(
                    read_ca_file(path)?,
                    provider.clone(),
                ),
                None => rustls_platform_verifier::Verifier::new(provider.clone()),
            }
            .map_err(|e| format!("Could not set up certificate verification: {e}"))?;
            Arc::new(verifier)
        }
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("Could not set up TLS: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(TlsSetup {
        mode,
        config: Some(Arc::new(config)),
    })
}

fn read_ca_file(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("Could not read the CA file {path}: {e}"))?;
    let certs = CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("The CA file {path} is not valid PEM: {e}"))?;
    if certs.is_empty() {
        return Err(format!("The CA file {path} holds no PEM certificate."));
    }
    Ok(certs)
}

/// Encrypts without checking who the server is (`require`, `prefer`, and
/// `trustServerCertificate`). Handshake signatures are still checked, so the session key is
/// really the certificate holder's, whoever that is.
#[derive(Debug)]
struct NoVerification(Arc<CryptoProvider>);

impl ServerCertVerifier for NoVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tls(mode: Option<TlsMode>, ca_file: Option<&str>, trust: bool) -> Tls {
        Tls {
            mode,
            ca_file: ca_file.map(String::from),
            trust_server_certificate: trust,
        }
    }

    #[test]
    fn loopback_matches_the_dialog_rule() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "[::1]",
        ] {
            assert!(is_loopback(host), "{host}");
        }
        for host in ["db.example.com", "10.0.0.1", "", "localhost.example.com"] {
            assert!(!is_loopback(host), "{host}");
        }
    }

    #[test]
    fn mode_table() {
        use TlsMode::*;
        let cases = [
            (None, "localhost", Prefer),
            (None, "db.example.com", Verify),
            (Some(tls(None, None, false)), "db.example.com", Verify),
            (
                Some(tls(Some(Disable), None, false)),
                "db.example.com",
                Disable,
            ),
            (
                Some(tls(Some(Disable), None, true)),
                "db.example.com",
                Disable,
            ),
            (
                Some(tls(Some(Prefer), None, false)),
                "db.example.com",
                Prefer,
            ),
            (Some(tls(Some(Require), None, false)), "localhost", Require),
            (Some(tls(Some(Verify), None, false)), "localhost", Verify),
            (
                Some(tls(Some(Verify), None, true)),
                "db.example.com",
                Require,
            ),
            (Some(tls(None, None, true)), "db.example.com", Require),
            (Some(tls(Some(Prefer), None, true)), "localhost", Require),
        ];
        for (tls, host, expected) in cases {
            assert_eq!(
                effective_mode(tls.as_ref(), host),
                expected,
                "{tls:?} {host}"
            );
            let setup = setup(tls.as_ref(), host).unwrap();
            assert_eq!(setup.mode, expected);
            assert_eq!(
                setup.config.is_some(),
                expected != Disable,
                "{tls:?} {host}"
            );
        }
    }

    #[test]
    fn a_bad_ca_file_fails_verify_with_its_path() {
        let missing =
            std::env::temp_dir().join(format!("bashboard-no-such-ca-{}.pem", std::process::id()));
        let missing = missing.to_string_lossy().into_owned();
        let error = setup(
            Some(&tls(Some(TlsMode::Verify), Some(&missing), false)),
            "db",
        )
        .err()
        .unwrap();
        assert!(
            error.contains("Could not read the CA file") && error.contains(&missing),
            "{error}"
        );

        let empty =
            std::env::temp_dir().join(format!("bashboard-empty-ca-{}.pem", std::process::id()));
        std::fs::write(&empty, "not a certificate\n").unwrap();
        let empty_path = empty.to_string_lossy().into_owned();
        let error = setup(
            Some(&tls(Some(TlsMode::Verify), Some(&empty_path), false)),
            "db",
        )
        .err()
        .unwrap();
        let _ = std::fs::remove_file(&empty);
        assert!(error.contains("holds no PEM certificate"), "{error}");

        // Require ignores the CA file, since it does not verify.
        assert!(
            setup(
                Some(&tls(Some(TlsMode::Require), Some(&missing), false)),
                "db"
            )
            .is_ok()
        );
    }
}
