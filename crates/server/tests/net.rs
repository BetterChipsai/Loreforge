//! The HTTP client builder (`net`), in a test binary of its own: whether a process-wide rustls
//! crypto provider is installed is process-global state, which no other test may change here.

#[test]
fn a_client_builds_without_a_process_wide_crypto_provider() {
    use rustls::crypto::CryptoProvider;

    assert!(
        CryptoProvider::get_default().is_none(),
        "nothing in the server installs a process-wide provider"
    );
    loreforge_server::net::client_builder()
        .build()
        .expect("the preconfigured client builds");
    assert!(
        CryptoProvider::get_default().is_none(),
        "building a client installs none"
    );
}
