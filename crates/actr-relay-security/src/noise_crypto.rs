use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{AeadInPlace, KeyInit},
};
use curve25519_dalek::montgomery::MontgomeryPoint;
use sha2::{Digest, Sha256};
use snow::{
    Error,
    params::{CipherChoice, DHChoice, HashChoice},
    resolvers::CryptoResolver,
    types::{Cipher, Dh, Hash, Random},
};
use zeroize::Zeroizing;

// Snow 0.10.0's default resolver requires its Curve25519 4.x dependency even
// when a caller supplies X25519. Adapt the primitives used by PATTERN instead.
pub(super) struct Resolver;

impl CryptoResolver for Resolver {
    fn resolve_rng(&self) -> Option<Box<dyn Random>> {
        Some(Box::new(OsRandom))
    }

    fn resolve_dh(&self, choice: &DHChoice) -> Option<Box<dyn Dh>> {
        match choice {
            DHChoice::Curve25519 => Some(Box::<X25519>::default()),
            _ => None,
        }
    }

    fn resolve_hash(&self, choice: &HashChoice) -> Option<Box<dyn Hash>> {
        match choice {
            HashChoice::SHA256 => Some(Box::<Sha256Hash>::default()),
            _ => None,
        }
    }

    fn resolve_cipher(&self, choice: &CipherChoice) -> Option<Box<dyn Cipher>> {
        match choice {
            CipherChoice::ChaChaPoly => Some(Box::<ChaChaPoly>::default()),
            _ => None,
        }
    }
}

struct OsRandom;

impl Random for OsRandom {
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), Error> {
        getrandom::getrandom(dest).map_err(|_| Error::Rng)
    }
}

#[derive(Default)]
struct X25519 {
    private_key: Zeroizing<[u8; 32]>,
    public_key: [u8; 32],
}

impl Dh for X25519 {
    fn name(&self) -> &'static str {
        "25519"
    }

    fn pub_len(&self) -> usize {
        self.public_key.len()
    }

    fn priv_len(&self) -> usize {
        self.private_key.len()
    }

    fn set(&mut self, private_key: &[u8]) {
        self.private_key.copy_from_slice(private_key);
        self.public_key = MontgomeryPoint::mul_base_clamped(*self.private_key).to_bytes();
    }

    fn generate(&mut self, rng: &mut dyn Random) -> Result<(), Error> {
        let mut private_key = Zeroizing::new([0; 32]);
        rng.try_fill_bytes(private_key.as_mut())?;
        self.set(private_key.as_ref());
        Ok(())
    }

    fn pubkey(&self) -> &[u8] {
        &self.public_key
    }

    fn privkey(&self) -> &[u8] {
        self.private_key.as_ref()
    }

    fn dh(&self, public_key: &[u8], out: &mut [u8]) -> Result<(), Error> {
        let point = MontgomeryPoint(*public_key.first_chunk::<32>().ok_or(Error::Dh)?);
        let out = out.first_chunk_mut::<32>().ok_or(Error::Dh)?;
        *out = point.mul_clamped(*self.private_key).to_bytes();
        Ok(())
    }
}

#[derive(Default)]
struct Sha256Hash(Sha256);

impl Hash for Sha256Hash {
    fn name(&self) -> &'static str {
        "SHA256"
    }

    fn block_len(&self) -> usize {
        64
    }

    fn hash_len(&self) -> usize {
        32
    }

    fn reset(&mut self) {
        self.0.reset();
    }

    fn input(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    fn result(&mut self, out: &mut [u8]) {
        out[..32].copy_from_slice(&self.0.finalize_reset());
    }
}

struct ChaChaPoly(ChaCha20Poly1305);

impl Default for ChaChaPoly {
    fn default() -> Self {
        Self(ChaCha20Poly1305::new(&Default::default()))
    }
}

fn chacha_nonce(counter: u64) -> Nonce {
    let mut nonce = Nonce::default();
    nonce[4..].copy_from_slice(&counter.to_le_bytes());
    nonce
}

impl Cipher for ChaChaPoly {
    fn name(&self) -> &'static str {
        "ChaChaPoly"
    }

    fn set(&mut self, key: &[u8; 32]) {
        self.0 = ChaCha20Poly1305::new(key.into());
    }

    fn encrypt(&self, nonce: u64, aad: &[u8], plaintext: &[u8], out: &mut [u8]) -> usize {
        let (message, tag_out) = out.split_at_mut(plaintext.len());
        message.copy_from_slice(plaintext);
        let tag = self
            .0
            .encrypt_in_place_detached(&chacha_nonce(nonce), aad, message)
            .expect("Noise message length is within ChaChaPoly limits");
        tag_out[..tag.len()].copy_from_slice(&tag);
        message.len() + tag.len()
    }

    fn decrypt(
        &self,
        nonce: u64,
        aad: &[u8],
        ciphertext: &[u8],
        out: &mut [u8],
    ) -> Result<usize, Error> {
        let (ciphertext, tag) = ciphertext.split_last_chunk::<16>().ok_or(Error::Decrypt)?;
        let message = out.get_mut(..ciphertext.len()).ok_or(Error::Decrypt)?;
        message.copy_from_slice(ciphertext);
        self.0
            .decrypt_in_place_detached(&chacha_nonce(nonce), aad, message, tag.into())
            .map_err(|_| Error::Decrypt)?;
        Ok(message.len())
    }
}
