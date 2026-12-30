//! Transient HomeKit pairing (SRP-6a, fixed PIN 3939) and the encrypted channel it sets up.
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use hkdf::Hkdf;
use num_bigint::BigUint;
use rand::RngCore;
use sha2::{Digest, Sha512};
use std::io;

// RFC 5054 / RFC 3526 3072-bit group, generator 5 for HomeKit.
const N_HEX: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";
const USER: &[u8] = b"Pair-Setup";
const PIN: &[u8] = b"3939";

fn h(parts: &[&[u8]]) -> Vec<u8> {
    let mut d = Sha512::new();
    parts.iter().for_each(|p| d.update(p));
    d.finalize().to_vec()
}

fn pad(n: &BigUint) -> Vec<u8> {
    let b = n.to_bytes_be();
    let mut v = vec![0; 384 - b.len()];
    v.extend(b);
    v
}

/// Client side of SRP. Returns (A, proof, session key K, expected server proof).
pub fn srp_client(salt: &[u8], b_pub: &[u8]) -> io::Result<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> {
    let n = BigUint::parse_bytes(N_HEX.as_bytes(), 16).unwrap();
    let g = BigUint::from(5u8);
    let b = BigUint::from_bytes_be(b_pub);
    if b_pub.len() > 384 || &b % &n == BigUint::from(0u8) {
        return Err(io::Error::other("speaker sent an invalid pairing key"));
    }
    let mut secret = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut secret);
    let a = BigUint::from_bytes_be(&secret);
    let a_pub = pad(&g.modpow(&a, &n));
    let x = BigUint::from_bytes_be(&h(&[salt, &h(&[USER, b":", PIN])]));
    let k = BigUint::from_bytes_be(&h(&[&pad(&n), &pad(&g)]));
    let u = BigUint::from_bytes_be(&h(&[&a_pub, &pad(&b)]));
    let base = (&b + &n - (k * g.modpow(&x, &n)) % &n) % &n;
    let key = h(&[&pad(&base.modpow(&(a + u * x), &n))]);
    let hn = h(&[&pad(&n)]);
    let hg = h(&[&[5]]);
    let xor: Vec<u8> = hn.iter().zip(&hg).map(|(a, b)| a ^ b).collect();
    let proof = h(&[&xor, &h(&[USER]), salt, &a_pub, &pad(&b), &key]);
    let expect = h(&[&a_pub, &proof, &key]);
    Ok((a_pub, proof, key, expect))
}

pub fn derive(ikm: &[u8], salt: &str, info: &str) -> [u8; 32] {
    let mut out = [0; 32];
    Hkdf::<Sha512>::new(Some(salt.as_bytes()), ikm).expand(info.as_bytes(), &mut out).unwrap();
    out
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut n = [0; 12];
    n[4..].copy_from_slice(&counter.to_le_bytes());
    n
}

pub fn seal(key: &[u8; 32], counter: u64, aad: &[u8], msg: &[u8]) -> Vec<u8> {
    ChaCha20Poly1305::new(key.into()).encrypt(&nonce(counter).into(), Payload { msg, aad }).unwrap()
}

pub fn open(key: &[u8; 32], counter: u64, aad: &[u8], msg: &[u8]) -> io::Result<Vec<u8>> {
    ChaCha20Poly1305::new(key.into())
        .decrypt(&nonce(counter).into(), Payload { msg, aad })
        .map_err(|_| io::Error::other("could not decrypt data from the speaker"))
}

/// TLV8 lists; values over 255 bytes are split into repeated entries.
pub fn tlv_encode(items: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = vec![];
    for (t, v) in items {
        for c in v.chunks(255) {
            out.extend([*t, c.len() as u8]);
            out.extend(c);
        }
    }
    out
}

pub fn tlv_get(data: &[u8], want: u8) -> Option<Vec<u8>> {
    let (mut i, mut out) = (0, None::<Vec<u8>>);
    while i + 2 <= data.len() {
        let end = i + 2 + data[i + 1] as usize;
        if data[i] == want {
            out.get_or_insert_with(Vec::new).extend(data.get(i + 2..end)?);
        }
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tlv_round_trip_splits_long_values() {
        let v = vec![7u8; 384];
        let e = tlv_encode(&[(6, &[3]), (3, &v)]);
        assert_eq!(tlv_get(&e, 3).unwrap(), v);
        assert_eq!(tlv_get(&e, 6).unwrap(), [3]);
        assert!(tlv_get(&e, 9).is_none());
        assert!(tlv_get(&[3, 200, 1], 3).is_none());
    }
    #[test]
    fn tampered_data_is_rejected() {
        let mut c = seal(&[1; 32], 5, b"aad", b"hello");
        assert_eq!(open(&[1; 32], 5, b"aad", &c).unwrap(), b"hello");
        c[0] ^= 1;
        assert!(open(&[1; 32], 5, b"aad", &c).is_err());
    }
    #[test]
    fn zero_server_key_is_rejected() {
        assert!(srp_client(&[0; 16], &[0; 384]).is_err());
    }
}
