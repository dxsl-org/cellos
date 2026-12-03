use super::*;
use clatter::crypto::{cipher::ChaChaPoly, hash::Sha256};
use clatter::handshakepattern::noise_kk_psk0;
use clatter::NqHandshakeCore;
use rand_chacha::ChaCha20Rng;
use rand_core::{CryptoRng, RngCore, SeedableRng};

#[derive(Clone)]
struct TestRng(ChaCha20Rng);

impl Default for TestRng {
    fn default() -> Self {
        Self(ChaCha20Rng::from_seed([0x42; 32]))
    }
}

impl RngCore for TestRng {
    fn next_u32(&mut self) -> u32 {
        self.0.next_u32()
    }
    fn next_u64(&mut self) -> u64 {
        self.0.next_u64()
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        self.0.fill_bytes(dest);
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.0.try_fill_bytes(dest)
    }
}

impl CryptoRng for TestRng {}

#[test]
fn opaque_static_key_contains_only_handle_epoch_and_public_metadata() {
    let pair = OpaqueStaticKey::new(NodeIdentityHandle(7), BindingEpoch(9), [0xA5; 32])
        .unwrap()
        .into_keypair();
    assert_eq!(pair.public, [0xA5; 32]);
    assert_eq!(pair.secret[0], TAG_OPAQUE);
    assert_eq!(read_u32(pair.secret.as_slice(), HANDLE.start), 7);
    assert_eq!(read_u64(pair.secret.as_slice(), BINDING_EPOCH.start), 9);
    assert!(pair.secret[13..45].iter().all(|byte| *byte == 0));
    assert_eq!(KmsBackedX25519::pubkey(&pair.secret), pair.public);
}

#[test]
fn clatter_accepts_opaque_static_and_local_ephemeral_keys() {
    let static_pair = OpaqueStaticKey::new(NodeIdentityHandle(7), BindingEpoch(9), [0xA5; 32])
        .unwrap()
        .into_keypair();
    let ephemeral = KmsBackedX25519::genkey_rng(&mut TestRng::default()).unwrap();
    let handshake = NqHandshakeCore::<KmsBackedX25519, ChaChaPoly, Sha256, TestRng>::new(
        noise_kk_psk0(),
        &[],
        true,
        Some(static_pair),
        Some(ephemeral),
        Some([0x5C; 32]),
        None,
    );
    assert!(handshake.is_ok());
}

#[test]
fn clatter_accepts_local_fallback_static_and_ephemeral_keys() {
    let mut rng = TestRng::default();
    let static_pair = KmsBackedX25519::genkey_rng(&mut rng).unwrap();
    let ephemeral = KmsBackedX25519::genkey_rng(&mut rng).unwrap();
    let handshake = NqHandshakeCore::<KmsBackedX25519, ChaChaPoly, Sha256, TestRng>::new(
        noise_kk_psk0(),
        &[],
        true,
        Some(static_pair),
        Some(ephemeral),
        Some([0x5C; 32]),
        None,
    );
    assert!(handshake.is_ok());
}

#[test]
fn opaque_static_dh_is_host_fail_closed() {
    let static_pair = OpaqueStaticKey::new(NodeIdentityHandle(7), BindingEpoch(9), [0xA5; 32])
        .unwrap()
        .into_keypair();
    assert!(matches!(
        KmsBackedX25519::dh(&static_pair.secret, &[0x5C; 32]),
        Err(clatter::error::DhError::KeyGeneration)
    ));
}

#[test]
fn invalid_opaque_metadata_fails_closed() {
    assert!(OpaqueStaticKey::new(NodeIdentityHandle(0), BindingEpoch(1), [1; 32]).is_none());
    assert!(OpaqueStaticKey::new(NodeIdentityHandle(1), BindingEpoch(0), [1; 32]).is_none());
    assert!(OpaqueStaticKey::new(NodeIdentityHandle(1), BindingEpoch(1), [0; 32]).is_none());
    assert_eq!(KmsBackedX25519::pubkey(&PrivateRepr::new_zero()), [0; 32]);
}

#[test]
fn local_ephemeral_dh_rejects_all_zero_output() {
    let local = KmsBackedX25519::genkey_rng(&mut TestRng::default()).unwrap();
    assert!(matches!(
        KmsBackedX25519::dh(&local.secret, &[0; 32]),
        Err(clatter::error::DhError::KeyGeneration)
    ));
}

/// RFC 7748 §6.1: the local path must agree with standard X25519 so peers on
/// any implementation derive the same Noise keys.
#[test]
fn local_dh_matches_rfc7748_vectors() {
    let hex = |s: &str| -> [u8; 32] {
        core::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    };
    let alice_secret = hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let alice_public = hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let bob_public = hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let shared = hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

    let mut local = PrivateRepr::new_zero();
    local[0] = TAG_LOCAL;
    local[LOCAL_SECRET].copy_from_slice(&alice_secret);
    local[PUBLIC_KEY].copy_from_slice(&alice_public);
    assert_eq!(KmsBackedX25519::pubkey(&local), alice_public);
    assert_eq!(
        KmsBackedX25519::dh(&local, &bob_public).unwrap().as_slice(),
        &shared
    );
}

#[test]
fn generated_public_key_is_the_secret_times_the_basepoint() {
    let pair = KmsBackedX25519::genkey_rng(&mut TestRng::default()).unwrap();
    let secret: [u8; 32] = pair.secret[LOCAL_SECRET].try_into().unwrap();
    assert_eq!(pair.public, x25519(secret, X25519_BASEPOINT_BYTES));
    assert_eq!(KmsBackedX25519::pubkey(&pair.secret), pair.public);
}

fn ready_snapshot() -> (
    BrokerBindingPayload,
    NodeIdentityStatusPayload,
    AcquireNodeIdentityPayload,
) {
    (
        BrokerBindingPayload {
            binding_epoch: BindingEpoch(9),
            bound_cell_id: 2,
            bound_generation: 3,
            bound_service_tid: 8,
        },
        NodeIdentityStatusPayload {
            state: NodeIdentityState::Ready,
            provider: KmsProviderKind::HardwareSealed,
            remote_allowed: 1,
            reserved: 0,
            binding_epoch: BindingEpoch(9),
            blob_revision: 4,
            policy_epoch: 7,
            public_key: [0xA5; 32],
        },
        AcquireNodeIdentityPayload {
            handle: NodeIdentityHandle(6),
            provider: KmsProviderKind::HardwareSealed,
            state: NodeIdentityState::Ready,
            reserved: 0,
            binding_epoch: BindingEpoch(9),
            blob_revision: 4,
            public_key: [0xA5; 32],
        },
    )
}

#[test]
fn matching_ready_snapshot_builds_opaque_identity() {
    let (binding, status, acquired) = ready_snapshot();
    assert!(opaque_key_from_kms(binding, status, acquired).is_some());
}

#[test]
fn mixed_or_nonready_snapshot_fails_closed() {
    let (binding, status, acquired) = ready_snapshot();

    let mut denied = status;
    denied.remote_allowed = 0;
    assert!(opaque_key_from_kms(binding, denied, acquired).is_none());

    let mut stale = acquired;
    stale.binding_epoch = BindingEpoch(8);
    assert!(opaque_key_from_kms(binding, status, stale).is_none());

    let mut wrong_revision = acquired;
    wrong_revision.blob_revision = 5;
    assert!(opaque_key_from_kms(binding, status, wrong_revision).is_none());

    let mut wrong_public = acquired;
    wrong_public.public_key = [0x5C; 32];
    assert!(opaque_key_from_kms(binding, status, wrong_public).is_none());
}
