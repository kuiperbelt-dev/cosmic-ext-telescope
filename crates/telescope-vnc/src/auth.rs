//! The two sign-ins that send a proof of the password over a connection that is not encrypted.

use des::cipher::{BlockCipherEncrypt as _, KeyInit as _};
use openssl::bn::{BigNum, BigNumContext};
use openssl::error::ErrorStack;
use openssl::hash::{MessageDigest, hash};
use openssl::symm::{Cipher, Crypter, Mode};

/// The answer to the server's challenge (RFC 6143 7.2.2): the challenge encrypted with DES, the key
/// being the first eight bytes of the password with the bits of each byte in reverse order.
pub fn vnc_response(password: &str, challenge: [u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (to, from) in key.iter_mut().zip(password.bytes()) {
        *to = from.reverse_bits();
    }
    let des = des::Des::new(&key.into());
    let mut response = challenge;
    for block in response.chunks_exact_mut(8) {
        let block: &mut [u8; 8] = block.try_into().expect("eight bytes");
        des.encrypt_block(block.into());
    }
    response
}

/// Apple's name and password (security type 30), as the community protocol document describes it:
/// Diffie-Hellman, the MD5 of the shared secret as an AES-128 key, and name and password in 64
/// bytes each, encrypted with it. Returns what is sent: the 128 encrypted bytes and our public key.
///
/// `random` is `modulus.len()` bytes of private key, and `filler` is what lies behind the ends of
/// the name and the password.
pub fn apple_response(
    generator: u16,
    modulus: &[u8],
    server_public: &[u8],
    random: &[u8],
    mut filler: [u8; 128],
    user: &str,
    password: &str,
) -> Result<Vec<u8>, ErrorStack> {
    let p = BigNum::from_slice(modulus)?;
    let private = BigNum::from_slice(random)?;
    let generator = BigNum::from_u32(generator.into())?;
    let server = BigNum::from_slice(server_public)?;
    let mut context = BigNumContext::new()?;
    let mut public = BigNum::new()?;
    public.mod_exp(&generator, &private, &p, &mut context)?;
    let mut shared = BigNum::new()?;
    shared.mod_exp(&server, &private, &p, &mut context)?;
    let length = i32::try_from(modulus.len()).unwrap_or(i32::MAX);
    let key = hash(MessageDigest::md5(), &shared.to_vec_padded(length)?)?;

    for (half, text) in filler.chunks_exact_mut(64).zip([user, password]) {
        let n = text.len().min(63);
        half[..n].copy_from_slice(&text.as_bytes()[..n]);
        half[n] = 0;
    }
    let mut aes = Crypter::new(Cipher::aes_128_ecb(), Mode::Encrypt, &key, None)?;
    aes.pad(false);
    let mut response = vec![0; filler.len() + 16];
    let n = aes.update(&filler, &mut response)?;
    response.truncate(n);
    response.extend(public.to_vec_padded(length)?);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_password_answers_as_servers_expect() {
        // DES of an all-zero block under an all-zero key is 8CA64DE9C1B123A7 (published test
        // value): an empty password.
        let zero = [0x8C, 0xA6, 0x4D, 0xE9, 0xC1, 0xB1, 0x23, 0xA7];
        assert_eq!(vnc_response("", [0; 16]), *[zero, zero].concat());
    }
}
