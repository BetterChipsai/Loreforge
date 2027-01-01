//! The voice server's part in the encryption group: it isn't a member, and proposes who joins and
//! who leaves. Modelled on libdave's own test (`cpp/test/external_sender.cpp`).

use openmls::prelude::tls_codec::{DeserializeBytes as _, Serialize as _};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;

pub struct Proposer {
    provider: OpenMlsRustCrypto,
    group: GroupId,
    signer: SignatureKeyPair,
    sender: ExternalSender,
}

impl Proposer {
    pub fn new(channel: u64) -> Self {
        let suite = Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256;
        let signer = SignatureKeyPair::new(suite.signature_algorithm()).unwrap();
        let sender = ExternalSender::new(
            signer.public().into(),
            BasicCredential::new(vec![0, 1, 1, 0]).into(),
        );
        Self {
            provider: OpenMlsRustCrypto::default(),
            group: GroupId::from_slice(&channel.to_be_bytes()),
            signer,
            sender,
        }
    }

    /// The content of opcode 25.
    pub fn introduction(&self) -> Vec<u8> {
        self.sender.tls_serialize_detached().unwrap()
    }

    /// The content of opcode 27 for somebody who joins, without the first byte.
    pub fn add(&self, epoch: u64, key_package: &[u8]) -> Vec<u8> {
        let key_package = KeyPackageIn::tls_deserialize_exact_bytes(key_package)
            .unwrap()
            .validate(self.provider.crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let message = ExternalProposal::new_add::<OpenMlsRustCrypto>(
            key_package,
            self.group.clone(),
            GroupEpoch::from(epoch),
            &self.signer,
            SenderExtensionIndex::new(0),
        );
        wrap(&message.unwrap())
    }

    /// The same for somebody who leaves.
    pub fn remove(&self, epoch: u64, leaf: LeafNodeIndex) -> Vec<u8> {
        let message = ExternalProposal::new_remove::<OpenMlsRustCrypto>(
            leaf,
            self.group.clone(),
            GroupEpoch::from(epoch),
            &self.signer,
            SenderExtensionIndex::new(0),
        );
        wrap(&message.unwrap())
    }
}

fn wrap(message: &MlsMessageOut) -> Vec<u8> {
    VLBytes::new(message.tls_serialize_detached().unwrap())
        .tls_serialize_detached()
        .unwrap()
}

/// Splits the content of opcode 28 into the commit and the welcome.
pub fn split(commit_welcome: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    let (_, rest) = MlsMessageIn::tls_deserialize_bytes(commit_welcome).unwrap();
    let commit = commit_welcome[..commit_welcome.len() - rest.len()].to_vec();
    (commit, (!rest.is_empty()).then(|| rest.to_vec()))
}

/// Where somebody is in the group.
pub fn leaf(group: &MlsGroup, user: u64) -> LeafNodeIndex {
    group
        .members()
        .find(|member| member.credential.serialized_content() == user.to_be_bytes())
        .unwrap()
        .index
}
