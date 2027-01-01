//! Native primitives behind `erlang/stdlib/crypto.erl`, on aws-lc-rs.
//!
//! One entry point, `crypto:nera_native/2`, takes an operation atom and a flat
//! list of binaries, atoms and small integers. `crypto.erl` owns OTP's argument
//! forms and error terms; this file only does the arithmetic. Keeping the term
//! decoding in one place means [`run`] is plain Rust that unit tests drive with
//! published vectors.
use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce};
use aws_lc_rs::agreement;
use aws_lc_rs::cipher::{
    DecryptingKey, DecryptionContext, EncryptingKey, EncryptionContext, PaddedBlockDecryptingKey,
    PaddedBlockEncryptingKey, UnboundCipherKey, AES_128, AES_192, AES_256,
};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::digest::{self, Digest};
use aws_lc_rs::encoding::{AsBigEndian, AsDer, Curve25519SeedBin, EcPrivateKeyBin};
use aws_lc_rs::hmac;
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{
    KeyPair as RsaKeyPair, KeyPairComponents, KeySize, OaepAlgorithm, OaepPrivateDecryptingKey,
    OaepPublicEncryptingKey, Pkcs1PrivateDecryptingKey, Pkcs1PublicEncryptingKey,
    PrivateDecryptingKey, PublicEncryptingKey, PublicKeyComponents, RsaParameters,
    RsaPssSaltLength, RsaSignaturePadding, OAEP_SHA1_MGF1SHA1, OAEP_SHA256_MGF1SHA256,
    OAEP_SHA384_MGF1SHA384, OAEP_SHA512_MGF1SHA512,
};
use aws_lc_rs::signature::{
    self, EcdsaCurve, EcdsaKeyPair, EcdsaSignatureFormat, EcdsaSigningAlgorithm,
    EcdsaVerificationAlgorithm, Ed25519KeyPair, KeyPair, RsaSignatureEncoding, UnparsedPublicKey,
    VerificationAlgorithm,
};
use md5::{Digest as _, Md5};

/// A decoded argument of [`run`].
pub(crate) enum Arg<'a> {
    /// Borrowed from the caller's term for the length of one synchronous call.
    Bin(&'a [u8]),
    Atom(String),
    Int(i64),
}

/// What [`run`] hands back to the term encoder.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Out {
    Bin(Vec<u8>),
    Bins(Vec<Vec<u8>>),
    Bool(bool),
    /// OTP's `error` atom, returned by AEAD decryption when the tag is wrong.
    ErrorAtom,
    /// A description; `crypto.erl` raises it as OTP's `{badarg, Where, Desc}`.
    Fail(&'static str),
}

use Out::{Bin, Bins, Bool, ErrorAtom, Fail};

fn bin<'a>(args: &[Arg<'a>], i: usize) -> Result<&'a [u8], Out> {
    match args.get(i) {
        Some(Arg::Bin(b)) => Ok(*b),
        _ => Err(Fail("Bad argument")),
    }
}
fn atom<'a>(args: &'a [Arg<'_>], i: usize) -> Result<&'a str, Out> {
    match args.get(i) {
        Some(Arg::Atom(a)) => Ok(a),
        _ => Err(Fail("Bad argument")),
    }
}
fn int(args: &[Arg], i: usize) -> Result<i64, Out> {
    match args.get(i) {
        Some(Arg::Int(n)) => Ok(*n),
        _ => Err(Fail("Bad argument")),
    }
}

/// Run one operation. Unknown operations and malformed arguments are `Fail`.
pub(crate) fn run(op: &str, args: &[Arg]) -> Out {
    match dispatch(op, args) {
        Ok(out) | Err(out) => out,
    }
}

fn dispatch(op: &str, a: &[Arg]) -> Result<Out, Out> {
    Ok(match op {
        "mac" => Bin(hmac_once(atom(a, 0)?, bin(a, 1)?, bin(a, 2)?)?),
        "pbkdf2" => Bin(pbkdf2(
            atom(a, 0)?,
            bin(a, 1)?,
            bin(a, 2)?,
            int(a, 3)?,
            int(a, 4)?,
        )?),
        "equals" => {
            let (x, y) = (bin(a, 0)?, bin(a, 1)?);
            Bool(x.len() == y.len() && verify_slices_are_equal(x, y).is_ok())
        }
        "exor" => {
            let (x, y) = (bin(a, 0)?, bin(a, 1)?);
            if x.len() != y.len() {
                return Err(Fail("Bad argument"));
            }
            Bin(x.iter().zip(y).map(|(p, q)| p ^ q).collect())
        }
        "cipher" => Bin(block_cipher(
            atom(a, 0)?,
            bin(a, 1)?,
            bin(a, 2)?,
            bin(a, 3)?,
            atom(a, 4)? == "true",
            atom(a, 5)?,
        )?),
        "aead" => aead_op(
            atom(a, 0)?,
            bin(a, 1)?,
            bin(a, 2)?,
            bin(a, 3)?,
            bin(a, 4)?,
            int(a, 5)?,
            atom(a, 6)? == "true",
            bin(a, 7)?,
        )?,
        "generate" => generate(atom(a, 0)?)?,
        "from_private" => from_private(atom(a, 0)?, bin(a, 1)?)?,
        "dh_peer" => Bool(dh_peer(atom(a, 0)?, bin(a, 1)?)?),
        "dh" => Bin(dh(atom(a, 0)?, bin(a, 1)?, bin(a, 2)?)?),
        "ecdsa_sign" => Bin(ecdsa_sign(
            atom(a, 0)?,
            atom(a, 1)?,
            bin(a, 2)?,
            bin(a, 3)?,
        )?),
        "ecdsa_verify" => Bool(ecdsa_verify(
            atom(a, 0)?,
            atom(a, 1)?,
            bin(a, 2)?,
            bin(a, 3)?,
            bin(a, 4)?,
        )?),
        "eddsa_sign" => {
            let key = Ed25519KeyPair::from_seed_unchecked(bin(a, 1)?)
                .map_err(|_| Fail("Can't EVP_PKEY_new_raw_private_key"))?;
            Bin(key.sign(bin(a, 0)?).as_ref().to_vec())
        }
        "eddsa_verify" => {
            // OTP refuses a public key that is not a raw 32-byte point instead
            // of reporting a failed verification.
            if bin(a, 2)?.len() != 32 {
                return Err(Fail("Couldn't get EDDSA public key"));
            }
            let key = UnparsedPublicKey::new(&signature::ED25519, bin(a, 2)?);
            Bool(key.verify(bin(a, 0)?, bin(a, 1)?).is_ok())
        }
        "rsa_sign" => Bin(rsa_sign(a)?),
        "rsa_verify" => Bool(rsa_verify(a)?),
        "rsa_generate" => rsa_generate(int(a, 0)?, bin(a, 1)?)?,
        "rsa_encrypt" => Bin(rsa_encrypt(a)?),
        "rsa_decrypt" => Bin(rsa_decrypt(a)?),
        _ => return Err(Fail("Unknown operation")),
    })
}

// ---- digests and HMAC --------------------------------------------------

fn digest_alg(name: &str) -> Option<&'static digest::Algorithm> {
    Some(match name {
        "sha" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        "sha224" => &digest::SHA224,
        "sha256" => &digest::SHA256,
        "sha384" => &digest::SHA384,
        "sha512" => &digest::SHA512,
        _ => return None,
    })
}

fn hmac_alg(name: &str) -> Option<hmac::Algorithm> {
    Some(match name {
        "sha" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "sha224" => hmac::HMAC_SHA224,
        "sha256" => hmac::HMAC_SHA256,
        "sha384" => hmac::HMAC_SHA384,
        "sha512" => hmac::HMAC_SHA512,
        _ => return None,
    })
}

/// aws-lc-rs has no MD5 HMAC; build it from the md-5 crate the runtime already
/// carries, per RFC 2104.
fn hmac_md5(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..16].copy_from_slice(&Md5::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Md5::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(data);
    let mut outer = Md5::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().to_vec()
}

/// A keyed HMAC that can be applied repeatedly, as PBKDF2 does.
enum Keyed {
    Aws(hmac::Key),
    Md5(Vec<u8>),
}

impl Keyed {
    fn new(digest: &str, key: &[u8]) -> Result<Keyed, Out> {
        if digest == "md5" {
            return Ok(Keyed::Md5(key.to_vec()));
        }
        let alg = hmac_alg(digest).ok_or(Fail("Bad digest algorithm for HMAC"))?;
        Ok(Keyed::Aws(hmac::Key::new(alg, key)))
    }
    fn sign(&self, data: &[u8]) -> Vec<u8> {
        match self {
            Keyed::Aws(k) => hmac::sign(k, data).as_ref().to_vec(),
            Keyed::Md5(k) => hmac_md5(k, data),
        }
    }
}

fn hmac_once(digest: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, Out> {
    Ok(Keyed::new(digest, key)?.sign(data))
}

/// Output length of each HMAC digest, to size PBKDF2 before it allocates.
fn mac_len(digest: &str) -> Option<usize> {
    Some(match digest {
        "md5" => 16,
        "sha" => 20,
        "sha224" => 28,
        "sha256" => 32,
        "sha384" => 48,
        "sha512" => 64,
        _ => return None,
    })
}

/// OTP 29.1.3's INT_MAX limits on both counts and both byte strings.
fn pbkdf2_limits(iter: i64, len: i64, pass_len: usize, salt_len: usize) -> Result<(), Out> {
    let max = i64::from(i32::MAX);
    let too_long = |n: usize| i64::try_from(n).map_or(true, |n| n > max);
    if iter > max || len > max || too_long(pass_len) || too_long(salt_len) {
        return Err(Fail("Must be <= INT_MAX"));
    }
    Ok(())
}

/// RFC 8018 section 5.2 over [`Keyed`], so every HMAC digest OTP accepts works.
/// Both counts are the caller's: like OTP 29.1.3 they are limited to INT_MAX, and
/// the output is reserved fallibly, before any work starts.
fn pbkdf2(digest: &str, pass: &[u8], salt: &[u8], iter: i64, len: i64) -> Result<Vec<u8>, Out> {
    let hlen = mac_len(digest).ok_or(Fail("Bad digest type"))?;
    if iter < 1 || len < 1 {
        return Err(Fail("Must be > 0"));
    }
    pbkdf2_limits(iter, len, pass.len(), salt.len())?;
    // At most INT_MAX / hlen blocks, so the u32 block counter cannot overflow.
    let len = len as usize;
    let mut out = Vec::new();
    // The last block is appended whole before truncation, so reserve it too.
    out.try_reserve_exact(len + hlen)
        .map_err(|_| Fail("Can't allocate binary"))?;
    let prf = Keyed::new(digest, pass)?;
    let mut block: u32 = 1;
    while out.len() < len {
        let mut seed = salt.to_vec();
        seed.extend_from_slice(&block.to_be_bytes());
        let mut u = prf.sign(&seed);
        let mut t = u.clone();
        for _ in 1..iter {
            u = prf.sign(&u);
            t.iter_mut().zip(&u).for_each(|(x, y)| *x ^= y);
        }
        out.extend_from_slice(&t);
        block = block.wrapping_add(1);
    }
    out.truncate(len);
    Ok(out)
}

// ---- block ciphers -----------------------------------------------------

const BLOCK: usize = 16;

fn aes_key(key: &[u8]) -> Result<UnboundCipherKey, Out> {
    let alg = match key.len() {
        16 => &AES_128,
        24 => &AES_192,
        32 => &AES_256,
        _ => return Err(Fail("Bad key size")),
    };
    UnboundCipherKey::new(alg, key).map_err(|_| Fail("Bad key size"))
}

fn iv128(iv: &[u8]) -> Result<FixedLength<16>, Out> {
    FixedLength::<16>::try_from(iv).map_err(|_| Fail("Bad iv size"))
}

/// AES in CBC, CTR or ECB. `padding` is `default`, `none`, `zero` or `pkcs7`.
/// `default` is OTP's boolean-flag form: whole blocks only, and a trailing
/// partial block is dropped. An explicit `none` raises for a partial block, and
/// `zero` pads on encryption; both fail to finish a partial block on decryption.
pub(super) fn block_cipher(
    mode: &str,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    encrypt: bool,
    padding: &str,
) -> Result<Vec<u8>, Out> {
    let ukey = aes_key(key)?;
    // CTR and CFB are stream modes: any length, no padding.
    let stream = mode == "ctr" || mode == "cfb";
    let padded = padding == "pkcs7" && !stream;
    if mode != "ecb" {
        iv128(iv)?;
    }
    let partial = !data.len().is_multiple_of(BLOCK);
    if !stream && partial && !padded {
        match (padding, encrypt) {
            ("none", true) => return Err(Fail("Padding 'none' but unfilled last block")),
            ("none" | "zero", false) => return Err(Fail("Can't finalize")),
            _ => {}
        }
    }
    let mut buf = data.to_vec();
    if encrypt && padding == "zero" && !stream && !buf.len().is_multiple_of(BLOCK) {
        buf.resize(buf.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    if !padded && !stream {
        buf.truncate(buf.len() / BLOCK * BLOCK);
    }
    let ctx_iv = || -> Result<FixedLength<16>, Out> { iv128(iv) };
    let fail = |_| Fail("Cipher operation failed");
    match (mode, encrypt, padded) {
        ("cbc", true, true) => {
            let k = PaddedBlockEncryptingKey::cbc_pkcs7(ukey).map_err(fail)?;
            k.less_safe_encrypt(&mut buf, EncryptionContext::Iv128(ctx_iv()?))
                .map_err(fail)?;
        }
        ("cbc", false, true) => {
            let k = PaddedBlockDecryptingKey::cbc_pkcs7(ukey).map_err(fail)?;
            let n = k
                .decrypt(&mut buf, DecryptionContext::Iv128(ctx_iv()?))
                .map_err(|_| Fail("Padding check failed"))?
                .len();
            buf.truncate(n);
        }
        ("ecb", true, true) => {
            let k = PaddedBlockEncryptingKey::ecb_pkcs7(ukey).map_err(fail)?;
            k.less_safe_encrypt(&mut buf, EncryptionContext::None)
                .map_err(fail)?;
        }
        ("ecb", false, true) => {
            let k = PaddedBlockDecryptingKey::ecb_pkcs7(ukey).map_err(fail)?;
            let n = k
                .decrypt(&mut buf, DecryptionContext::None)
                .map_err(|_| Fail("Padding check failed"))?
                .len();
            buf.truncate(n);
        }
        (_, _, true) => return Err(Fail("Unknown cipher")),
        (m, true, false) => {
            let (k, ctx) = match m {
                "cbc" => (
                    EncryptingKey::cbc(ukey),
                    EncryptionContext::Iv128(ctx_iv()?),
                ),
                "ctr" => (
                    EncryptingKey::ctr(ukey),
                    EncryptionContext::Iv128(ctx_iv()?),
                ),
                "cfb" => (
                    EncryptingKey::cfb128(ukey),
                    EncryptionContext::Iv128(ctx_iv()?),
                ),
                "ecb" => (EncryptingKey::ecb(ukey), EncryptionContext::None),
                _ => return Err(Fail("Unknown cipher")),
            };
            k.map_err(fail)?
                .less_safe_encrypt(&mut buf, ctx)
                .map_err(fail)?;
        }
        (m, false, false) => {
            let (k, ctx) = match m {
                "cbc" => (
                    DecryptingKey::cbc(ukey),
                    DecryptionContext::Iv128(ctx_iv()?),
                ),
                "ctr" => (
                    DecryptingKey::ctr(ukey),
                    DecryptionContext::Iv128(ctx_iv()?),
                ),
                "cfb" => (
                    DecryptingKey::cfb128(ukey),
                    DecryptionContext::Iv128(ctx_iv()?),
                ),
                "ecb" => (DecryptingKey::ecb(ukey), DecryptionContext::None),
                _ => return Err(Fail("Unknown cipher")),
            };
            k.map_err(fail)?.decrypt(&mut buf, ctx).map_err(fail)?;
        }
    }
    Ok(buf)
}

// ---- AEAD --------------------------------------------------------------

/// Seal or open with AES-GCM or ChaCha20-Poly1305. Encrypting answers
/// `[Cipher, Tag]` with the tag cut to `tag_len`; decrypting answers the
/// plaintext, or the `error` atom when the tag does not verify, as OTP does.
///
/// aws-lc-rs fixes the nonce at 12 bytes and the tag at 16. A shorter GCM tag
/// is checked by decrypting with CTR (GCM's counter starts at 2 after a 12-byte
/// nonce), sealing the plaintext again and comparing the tag's prefix.
#[allow(clippy::too_many_arguments)]
fn aead_op(
    cipher: &str,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    aad: &[u8],
    tag_len: i64,
    encrypt: bool,
    tag: &[u8],
) -> Result<Out, Out> {
    let alg = match (cipher, key.len()) {
        ("aes_gcm", 16) => &aead::AES_128_GCM,
        ("aes_gcm", 24) => &aead::AES_192_GCM,
        ("aes_gcm", 32) => &aead::AES_256_GCM,
        ("chacha20_poly1305", 32) => &aead::CHACHA20_POLY1305,
        ("aes_gcm" | "chacha20_poly1305", _) => return Err(Fail("Bad key size")),
        _ => return Err(Fail("Unknown cipher")),
    };
    let nonce = || Nonce::try_assume_unique_for_key(iv).map_err(|_| Fail("Bad iv size"));
    let ukey = || LessSafeKey::new(aead::UnboundKey::new(alg, key).expect("key length checked"));
    // OTP 29.1.3 aead.c:281 rejects the nonce before it reads the tag (:332, :351).
    nonce()?;
    if encrypt {
        // aws-lc-rs seals ChaCha20-Poly1305 with the full tag only, and a short
        // tag could not be opened again, so both directions refuse it.
        if !(1..=16).contains(&tag_len) || (cipher == "chacha20_poly1305" && tag_len != 16) {
            return Err(Fail("Can't get Tag"));
        }
        let mut buf = data.to_vec();
        let full = ukey()
            .seal_in_place_separate_tag(nonce()?, Aad::from(aad), &mut buf)
            .map_err(|_| Fail("Cipher operation failed"))?;
        return Ok(Bins(vec![buf, full.as_ref()[..tag_len as usize].to_vec()]));
    }
    if cipher == "aes_gcm" && (tag.is_empty() || tag.len() > 16) {
        // OpenSSL cannot set such a tag, which OTP reports as a failed open.
        return Ok(ErrorAtom);
    }
    if tag.is_empty() || tag.len() > 16 {
        return Err(Fail("Bad tag"));
    }
    if tag.len() == 16 {
        let mut buf = data.to_vec();
        let ok = ukey()
            .open_in_place_separate_tag(nonce()?, Aad::from(aad), tag, &mut buf)
            .is_ok();
        return Ok(if ok { Bin(buf) } else { ErrorAtom });
    }
    if cipher != "aes_gcm" || iv.len() != 12 {
        return Err(Fail("Bad tag"));
    }
    let mut counter = [0u8; 16];
    counter[..12].copy_from_slice(iv);
    counter[15] = 2;
    let mut plain = data.to_vec();
    DecryptingKey::ctr(
        UnboundCipherKey::new(
            match key.len() {
                16 => &AES_128,
                24 => &AES_192,
                _ => &AES_256,
            },
            key,
        )
        .map_err(|_| Fail("Bad key size"))?,
    )
    .and_then(|k| {
        k.decrypt(
            &mut plain,
            DecryptionContext::Iv128(FixedLength::from(counter)),
        )
        .map(|_| ())
    })
    .map_err(|_| Fail("Cipher operation failed"))?;
    let mut again = plain.clone();
    let full = ukey()
        .seal_in_place_separate_tag(nonce()?, Aad::from(aad), &mut again)
        .map_err(|_| Fail("Cipher operation failed"))?;
    let good = verify_slices_are_equal(&full.as_ref()[..tag.len()], tag).is_ok();
    Ok(if good { Bin(plain) } else { ErrorAtom })
}

// ---- key agreement and signatures ---------------------------------------

fn agreement_alg(curve: &str) -> Option<&'static agreement::Algorithm> {
    Some(match curve {
        "secp256r1" | "prime256v1" => &agreement::ECDH_P256,
        "secp384r1" => &agreement::ECDH_P384,
        "secp521r1" => &agreement::ECDH_P521,
        "x25519" => &agreement::X25519,
        _ => return None,
    })
}

/// Generate a key pair: `[Public, Private]` for ECDH curves and X25519, and
/// `[Public, Seed]` for Ed25519.
fn generate(curve: &str) -> Result<Out, Out> {
    if curve == "ed25519" {
        let pair = Ed25519KeyPair::generate().map_err(|_| Fail("Couldn't generate key"))?;
        let seed = pair.seed().map_err(|_| Fail("Couldn't generate key"))?;
        let seed: Curve25519SeedBin = seed
            .as_be_bytes()
            .map_err(|_| Fail("Couldn't generate key"))?;
        return Ok(Bins(vec![
            pair.public_key().as_ref().to_vec(),
            seed.as_ref().to_vec(),
        ]));
    }
    let alg = agreement_alg(curve).ok_or(Fail("Couldn't get Curve definition"))?;
    let private =
        agreement::PrivateKey::generate(alg).map_err(|_| Fail("Couldn't generate key"))?;
    pair_of(&private)
}

fn pair_of(private: &agreement::PrivateKey) -> Result<Out, Out> {
    let public = private
        .compute_public_key()
        .map_err(|_| Fail("Couldn't get public key"))?;
    let raw = if private.algorithm() == &agreement::X25519 {
        let r: Curve25519SeedBin = private
            .as_be_bytes()
            .map_err(|_| Fail("Couldn't get private key"))?;
        r.as_ref().to_vec()
    } else {
        let r: EcPrivateKeyBin = private
            .as_be_bytes()
            .map_err(|_| Fail("Couldn't get private key"))?;
        r.as_ref().to_vec()
    };
    Ok(Bins(vec![public.as_ref().to_vec(), raw]))
}

/// The public key for a private key, as `generate_key/3` returns it.
fn from_private(curve: &str, private: &[u8]) -> Result<Out, Out> {
    if curve == "ed25519" {
        let pair = Ed25519KeyPair::from_seed_unchecked(private)
            .map_err(|_| Fail("Can't EVP_PKEY_new_raw_private_key"))?;
        return Ok(Bins(vec![
            pair.public_key().as_ref().to_vec(),
            private.to_vec(),
        ]));
    }
    let alg = agreement_alg(curve).ok_or(Fail("Couldn't get Curve definition"))?;
    let key = agreement::PrivateKey::from_private_key(alg, private).map_err(|_| {
        if curve == "x25519" {
            Fail("Can't EVP_PKEY_new_raw_private_key")
        } else {
            Fail("Bad private key")
        }
    })?;
    pair_of(&key)
}

/// Parse a peer public key without agreeing anything, the import OTP does
/// before it looks at the private term.
fn dh_peer(curve: &str, other_public: &[u8]) -> Result<bool, Out> {
    let alg = agreement_alg(curve).ok_or(Fail("Couldn't get Curve definition"))?;
    agreement::ParsedPublicKey::try_from(agreement::UnparsedPublicKey::new(alg, other_public))
        .map_err(|_| Fail("Can't do peer fromdata"))?;
    Ok(true)
}

fn dh(curve: &str, other_public: &[u8], private: &[u8]) -> Result<Vec<u8>, Out> {
    let alg = agreement_alg(curve).ok_or(Fail("Couldn't get Curve definition"))?;
    // OTP imports the peer (ecdh.c 80) before it builds the private key (ecdh.c
    // 100), so a bad peer wins over a bad private width; the parsed peer is
    // reused for the agreement.
    let peer =
        agreement::ParsedPublicKey::try_from(agreement::UnparsedPublicKey::new(alg, other_public))
            .map_err(|_| Fail("Can't do peer fromdata"))?;
    let key = agreement::PrivateKey::from_private_key(alg, private)
        .map_err(|_| Fail("Can't do fromdata"))?;
    agreement::agree(&key, peer, Fail("Can't do peer fromdata"), |s| {
        Ok(s.to_vec())
    })
}

fn digest_of(name: &str, data: &[u8]) -> Result<Digest, Out> {
    let alg = digest_alg(name).ok_or(Fail("Bad digest type"))?;
    Ok(digest::digest(alg, data))
}

fn ecdsa_curve(curve: &str) -> Option<EcdsaCurve> {
    Some(match curve {
        "secp256r1" | "prime256v1" => EcdsaCurve::P256,
        "secp384r1" => EcdsaCurve::P384,
        "secp521r1" => EcdsaCurve::P521,
        _ => return None,
    })
}

/// The SHA-2 digests OTP's ECDSA calls accept; the backend decides which curve
/// pairings it can sign or verify.
fn ecdsa_digest(dig: &str) -> Option<&'static digest::Algorithm> {
    match dig {
        "sha224" | "sha256" | "sha384" | "sha512" => digest_alg(dig),
        _ => None,
    }
}

fn ecdsa_signing_alg(curve: &str, dig: &str) -> Option<&'static EcdsaSigningAlgorithm> {
    EcdsaSigningAlgorithm::get(
        ecdsa_curve(curve)?,
        ecdsa_digest(dig)?,
        EcdsaSignatureFormat::ASN1,
    )
}

/// SHA-1 verification has no entry in the backend's lookup; it is kept for
/// signatures that already exist, never for signing.
fn ecdsa_verify_alg(curve: &str, dig: &str) -> Option<&'static dyn VerificationAlgorithm> {
    if dig == "sha" {
        return match curve {
            "secp256r1" | "prime256v1" => Some(&signature::ECDSA_P256_SHA1_ASN1),
            "secp521r1" => Some(&signature::ECDSA_P521_SHA1_ASN1),
            _ => None,
        };
    }
    let alg = EcdsaVerificationAlgorithm::get(
        ecdsa_curve(curve)?,
        ecdsa_digest(dig)?,
        EcdsaSignatureFormat::ASN1,
    )?;
    Some(alg)
}

fn ecdsa_sign(dig: &str, curve: &str, msg: &[u8], private: &[u8]) -> Result<Vec<u8>, Out> {
    let alg = ecdsa_signing_alg(curve, dig).ok_or(Fail("Bad digest type"))?;
    let ec = agreement_alg(curve).ok_or(Fail("Couldn't get Curve definition"))?;
    let public = agreement::PrivateKey::from_private_key(ec, private)
        .map_err(|_| Fail("Couldn't get ECDSA private key"))?
        .compute_public_key()
        .map_err(|_| Fail("Couldn't get ECDSA private key"))?;
    let pair = EcdsaKeyPair::from_private_key_and_public_key(alg, private, public.as_ref())
        .map_err(|_| Fail("Couldn't get ECDSA private key"))?;
    let d = digest_of(dig, msg)?;
    let sig = pair.sign_digest(&d);
    sig.map(|s| s.as_ref().to_vec())
        .map_err(|_| Fail("Cipher operation failed"))
}

fn ecdsa_verify(
    dig: &str,
    curve: &str,
    msg: &[u8],
    sig: &[u8],
    public: &[u8],
) -> Result<bool, Out> {
    let alg = ecdsa_verify_alg(curve, dig).ok_or(Fail("Bad digest type"))?;
    let ec = agreement_alg(curve).ok_or(Fail("Couldn't get Curve definition"))?;
    // A point that is not on the curve is an error in OTP, not `false`.
    agreement::ParsedPublicKey::try_from(agreement::UnparsedPublicKey::new(ec, public))
        .map_err(|_| Fail("Couldn't get ECDSA public key"))?;
    Ok(UnparsedPublicKey::new(alg, public).verify(msg, sig).is_ok())
}

// ---- RSA -----------------------------------------------------------------

fn rsa_padding(name: &str) -> Result<RsaSignaturePadding, Out> {
    match name {
        "pkcs1" => Ok(RsaSignaturePadding::PKCS1),
        "pss" => Ok(RsaSignaturePadding::PSS),
        _ => Err(Fail("Bad padding")),
    }
}

/// OTP's `rsa_pss_saltlen`: -1 is the digest length and a non-negative value is
/// used as given. OTP's -2 (detect or pick the length) has no aws-lc-rs
/// equivalent, so it is refused here and `crypto.erl` reports it as notsup.
fn salt_length(salt: i64) -> Result<RsaPssSaltLength, Out> {
    match salt {
        -1 => Ok(RsaPssSaltLength::Digest),
        0..=0xffff => Ok(RsaPssSaltLength::Custom(salt as u16)),
        _ => Err(Fail("Bad salt length")),
    }
}

/// An RSA integer as big-endian bytes without leading zeros, which is the form
/// aws-lc-rs wants for public components and OTP callers may or may not send.
fn trim_zeros(bytes: &[u8]) -> &[u8] {
    let first = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    &bytes[first..]
}

fn rsa_sign(a: &[Arg]) -> Result<Vec<u8>, Out> {
    let (padding, dig) = (rsa_padding(atom(a, 0)?)?, atom(a, 1)?);
    let (salt, msg) = (int(a, 2)?, bin(a, 3)?);
    let comp = |i: usize| bin(a, 4 + i);
    // OTP lists the key as [E, N, D, P, Q, DP, DQ, QInv].
    let pair = RsaKeyPair::from_components(&KeyPairComponents {
        public_key: PublicKeyComponents {
            n: trim_zeros(comp(1)?),
            e: trim_zeros(comp(0)?),
        },
        d: comp(2)?,
        p: comp(3)?,
        q: comp(4)?,
        dP: comp(5)?,
        dQ: comp(6)?,
        qInv: comp(7)?,
    })
    .map_err(|_| Fail("Couldn't get RSA private key"))?;
    let alg = ecdsa_digest(dig).ok_or(Fail("Bad digest type"))?;
    let length = if padding == RsaSignaturePadding::PSS {
        salt_length(salt)?
    } else {
        RsaPssSaltLength::Digest
    };
    let enc = RsaSignatureEncoding::get(padding, alg)
        .ok_or(Fail("Bad digest type"))?
        .copy_with_pss_salt_length(length);
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(&enc, &SystemRandom::new(), msg, &mut sig)
        .map_err(|_| Fail("Cipher operation failed"))?;
    Ok(sig)
}

fn rsa_verify(a: &[Arg]) -> Result<bool, Out> {
    let (padding, dig) = (rsa_padding(atom(a, 0)?)?, atom(a, 1)?);
    let (salt, msg, sig) = (int(a, 2)?, bin(a, 3)?, bin(a, 4)?);
    let key = PublicKeyComponents {
        e: trim_zeros(bin(a, 5)?),
        n: trim_zeros(bin(a, 6)?),
    };
    let check = |params: &RsaParameters| key.verify(params, msg, sig).is_ok();
    let base: &RsaParameters = match (padding, dig) {
        (RsaSignaturePadding::PKCS1, "sha") => {
            &signature::RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY
        }
        (RsaSignaturePadding::PKCS1, "sha256") => {
            &signature::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY
        }
        (RsaSignaturePadding::PKCS1, "sha512") => {
            &signature::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY
        }
        _ => RsaParameters::get(
            padding,
            ecdsa_digest(dig).ok_or(Fail("Bad digest type"))?,
            KeySize::Rsa2048,
        )
        .ok_or(Fail("Bad digest type"))?,
    };
    let length = if padding == RsaSignaturePadding::PSS {
        salt_length(salt)?
    } else {
        RsaPssSaltLength::Digest
    };
    Ok(check(&base.copy_with_pss_salt_length(length)))
}

fn oaep_algorithm(md: &str) -> Result<&'static OaepAlgorithm, Out> {
    match md {
        "sha" => Ok(&OAEP_SHA1_MGF1SHA1),
        "sha256" => Ok(&OAEP_SHA256_MGF1SHA256),
        "sha384" => Ok(&OAEP_SHA384_MGF1SHA384),
        "sha512" => Ok(&OAEP_SHA512_MGF1SHA512),
        _ => Err(Fail("Bad digest type")),
    }
}

/// One DER element with a definite length.
fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .iter()
            .copied()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

/// A DER INTEGER holding a non-negative big-endian number.
fn der_uint(bytes: &[u8]) -> Vec<u8> {
    let bytes = trim_zeros(bytes);
    let mut content = Vec::with_capacity(bytes.len() + 1);
    if bytes.first().is_none_or(|b| b & 0x80 != 0) {
        content.push(0);
    }
    content.extend_from_slice(bytes);
    der_tlv(2, &content)
}

/// The X.509 SubjectPublicKeyInfo of an RSA key, the form `PublicEncryptingKey` reads.
fn rsa_spki(e: &[u8], n: &[u8]) -> Vec<u8> {
    let mut key = der_uint(n);
    key.extend(der_uint(e));
    let key = der_tlv(0x30, &key);
    let mut bits = vec![0];
    bits.extend(key);
    let mut info = der_tlv(
        0x30,
        &[
            0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0,
        ],
    );
    info.extend(der_tlv(3, &bits));
    der_tlv(0x30, &info)
}

/// RSAES-PKCS1-v1_5 or RSAES-OAEP encryption with the public key (e, n).
/// Arguments: padding (`pkcs1` or `oaep`), digest, label, e, n, plaintext.
fn rsa_encrypt(a: &[Arg]) -> Result<Vec<u8>, Out> {
    let (padding, md, label) = (atom(a, 0)?, atom(a, 1)?, bin(a, 2)?);
    let key = PublicEncryptingKey::from_der(&rsa_spki(bin(a, 3)?, bin(a, 4)?))
        .map_err(|_| Fail("Couldn't get RSA public key"))?;
    let data = bin(a, 5)?;
    let mut out = vec![0u8; key.key_size_bytes()];
    let len = match padding {
        "pkcs1" => Pkcs1PublicEncryptingKey::new(key)
            .and_then(|k| k.encrypt(data, &mut out).map(|c| c.len())),
        "oaep" => {
            let algorithm = oaep_algorithm(md)?;
            OaepPublicEncryptingKey::new(key).and_then(|k| {
                k.encrypt(
                    algorithm,
                    data,
                    &mut out,
                    (!label.is_empty()).then_some(label),
                )
                .map(|c| c.len())
            })
        }
        _ => return Err(Fail("Bad padding")),
    }
    .map_err(|_| Fail("Cipher operation failed"))?;
    out.truncate(len);
    Ok(out)
}

/// The inverse of [`rsa_encrypt`]; the key is OTP's `[E, N, D, P, Q, DP, DQ, QInv]`
/// after the label.
fn rsa_decrypt(a: &[Arg]) -> Result<Vec<u8>, Out> {
    let (padding, md, label) = (atom(a, 0)?, atom(a, 1)?, bin(a, 2)?);
    let comp = |i: usize| bin(a, 3 + i);
    let pair = RsaKeyPair::from_components(&KeyPairComponents {
        public_key: PublicKeyComponents {
            n: trim_zeros(comp(1)?),
            e: trim_zeros(comp(0)?),
        },
        d: comp(2)?,
        p: comp(3)?,
        q: comp(4)?,
        dP: comp(5)?,
        dQ: comp(6)?,
        qInv: comp(7)?,
    })
    .map_err(|_| Fail("Couldn't get RSA private key"))?;
    let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&pair)
        .map_err(|_| Fail("Couldn't get RSA private key"))?;
    let key = PrivateDecryptingKey::from_pkcs8(der.as_ref())
        .map_err(|_| Fail("Couldn't get RSA private key"))?;
    let cipher = bin(a, 11)?;
    let mut out = vec![0u8; key.key_size_bytes()];
    let len = match padding {
        "pkcs1" => Pkcs1PrivateDecryptingKey::new(key)
            .and_then(|k| k.decrypt(cipher, &mut out).map(|p| p.len())),
        "oaep" => {
            let algorithm = oaep_algorithm(md)?;
            OaepPrivateDecryptingKey::new(key).and_then(|k| {
                k.decrypt(
                    algorithm,
                    cipher,
                    &mut out,
                    (!label.is_empty()).then_some(label),
                )
                .map(|p| p.len())
            })
        }
        _ => return Err(Fail("Bad padding")),
    }
    .map_err(|_| Fail("Cipher operation failed"))?;
    out.truncate(len);
    Ok(out)
}

/// RSA key generation: aws-lc-rs makes 2048, 3072 and 4096-bit keys with the
/// public exponent 65537, which covers what OTP's callers ask for. The result
/// is OTP's `[E, N, D, P, Q, DP, DQ, QInv]`.
fn rsa_generate(bits: i64, exponent: &[u8]) -> Result<Out, Out> {
    let size = match bits {
        2048 => KeySize::Rsa2048,
        3072 => KeySize::Rsa3072,
        4096 => KeySize::Rsa4096,
        _ => return Err(Fail("Bad modulus size")),
    };
    if exponent
        .iter()
        .skip_while(|b| **b == 0)
        .copied()
        .collect::<Vec<u8>>()
        != [1, 0, 1]
    {
        return Err(Fail("Bad public exponent"));
    }
    let pair = RsaKeyPair::generate(size).map_err(|_| Fail("Couldn't generate key"))?;
    let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&pair)
        .map_err(|_| Fail("Couldn't get RSA private key"))?;
    let ints = rsa_private_integers(der.as_ref()).ok_or(Fail("Couldn't get RSA private key"))?;
    // PKCS#1 order is n, e, d, p, q, dP, dQ, qInv; OTP lists e first.
    let mut it = ints.into_iter();
    let (n, e) = (it.next().unwrap(), it.next().unwrap());
    let mut out = vec![e, n];
    out.extend(it);
    Ok(Bins(out))
}

/// One DER element: its tag, content and the bytes after it.
fn der_next(buf: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = buf.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (
            rest[..n].iter().fold(0usize, |a, b| a << 8 | *b as usize),
            &rest[n..],
        )
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The eight key integers of an RSAPrivateKey inside a PKCS#8 wrapper, without
/// leading zeros, in the order n, e, d, p, q, dP, dQ, qInv.
fn rsa_private_integers(pkcs8: &[u8]) -> Option<Vec<Vec<u8>>> {
    let (_, info, _) = der_next(pkcs8)?;
    let (_, _version, rest) = der_next(info)?;
    let (_, _algorithm, rest) = der_next(rest)?;
    let (_, key, _) = der_next(rest)?;
    let (_, mut body, _) = der_next(key)?;
    let (_, _version, rest) = der_next(body)?;
    body = rest;
    let mut ints = Vec::new();
    while ints.len() < 8 {
        let (tag, value, rest) = der_next(body)?;
        if tag != 2 {
            return None;
        }
        ints.push(value.iter().skip_while(|b| **b == 0).copied().collect());
        body = rest;
    }
    Some(ints)
}

#[cfg(test)]
mod tests {
    //! Published vectors: RFC 4231 (HMAC), RFC 6070 (PBKDF2), NIST SP 800-38A
    //! (AES modes), the GCM specification's test cases 2 and 4, RFC 8439
    //! section 2.8.2, RFC 8032 section 7.1, RFC 7748 section 6.1, a NIST CAVS
    //! ECC CDH pair and RFC 6979 appendix A.2.5.
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
    /// An argument the test owns; `call` lends it to the dispatcher for one call.
    enum Item {
        Bin(Vec<u8>),
        Atom(String),
        Int(i64),
    }
    fn call(op: &str, items: &[Item]) -> Out {
        let args: Vec<Arg> = items
            .iter()
            .map(|i| match i {
                Item::Bin(v) => Arg::Bin(v),
                Item::Atom(s) => Arg::Atom(s.clone()),
                Item::Int(n) => Arg::Int(*n),
            })
            .collect();
        run(op, &args)
    }
    fn b(s: &str) -> Item {
        Item::Bin(h(s))
    }
    fn raw(s: &[u8]) -> Item {
        Item::Bin(s.to_vec())
    }
    fn a(s: &str) -> Item {
        Item::Atom(s.to_string())
    }
    fn unwrap_bin(o: Out) -> Vec<u8> {
        match o {
            Out::Bin(v) => v,
            other => panic!("expected a binary, got {other:?}"),
        }
    }

    #[test]
    fn hmac_matches_rfc4231() {
        let key = vec![0x0b; 20];
        for (digest, want) in [
            ("sha224", "896fb1128abbdf196832107cd49df33f47b4b1169912ba4f53684b22"),
            ("sha256", "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"),
            ("sha384", "afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59cfaea9ea9076ede7f4af152e8b2fa9cb6"),
            ("sha512", "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854"),
        ] {
            let got = call("mac", &[a(digest), raw(&key), raw(b"Hi There")]);
            assert_eq!(unwrap_bin(got), h(want), "{digest}");
        }
        let got = call(
            "mac",
            &[
                a("sha256"),
                raw(b"Jefe"),
                raw(b"what do ya want for nothing?"),
            ],
        );
        assert_eq!(
            unwrap_bin(got),
            h("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
    }

    #[test]
    fn hmac_md5_and_sha1_match_rfc2202() {
        let got = call("mac", &[a("md5"), raw(&[0x0b; 16]), raw(b"Hi There")]);
        assert_eq!(unwrap_bin(got), h("9294727a3638bb1c13f48ef8158bfc9d"));
        let got = call("mac", &[a("sha"), raw(&[0x0b; 20]), raw(b"Hi There")]);
        assert_eq!(
            unwrap_bin(got),
            h("b617318655057264e28bc0b6fb378c8ef146be00")
        );
    }

    #[test]
    fn pbkdf2_matches_rfc6070() {
        let cases = [
            (
                1,
                20,
                "0c60c80f961f0e71f3a9b524af6012062fe037a6",
                "password",
                "salt",
            ),
            (
                2,
                20,
                "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957",
                "password",
                "salt",
            ),
            (
                4096,
                20,
                "4b007901b765489abead49d926f721d065a429c1",
                "password",
                "salt",
            ),
            (
                4096,
                25,
                "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038",
                "passwordPASSWORDpassword",
                "saltSALTsaltSALTsaltSALTsaltSALTsalt",
            ),
        ];
        for (iter, len, want, pass, salt) in cases {
            let got = call(
                "pbkdf2",
                &[
                    a("sha"),
                    raw(pass.as_bytes()),
                    raw(salt.as_bytes()),
                    Item::Int(iter),
                    Item::Int(len),
                ],
            );
            assert_eq!(unwrap_bin(got), h(want), "{iter} iterations");
        }
    }

    /// OTP 29.1.3 refuses counts and sizes above INT_MAX before it allocates.
    /// The control calls the limit check alone, so a regression cannot reach
    /// an allocation or a derivation.
    #[test]
    fn pbkdf2_limits_follow_int_max() {
        let max = i64::from(i32::MAX);
        let refused = Err(Fail("Must be <= INT_MAX"));
        assert_eq!(pbkdf2_limits(max, max, 0, 0), Ok(()));
        assert_eq!(pbkdf2_limits(max + 1, 20, 1, 1), refused);
        assert_eq!(pbkdf2_limits(1, max + 1, 1, 1), refused);
        assert_eq!(pbkdf2_limits(1 << 40, 1 << 40, 1, 1), refused);
        assert_eq!(pbkdf2_limits(1, 20, max as usize + 1, 1), refused);
        assert_eq!(pbkdf2_limits(1, 20, 1, max as usize + 1), refused);
    }

    #[test]
    fn aes_modes_match_sp800_38a() {
        let key = "2b7e151628aed2a6abf7158809cf4f3c";
        let pt = "6bc1bee22e409f96e93d7e117393172a";
        let cipher = |mode: &str, iv: &str, data: &str, enc: &str, pad: &str| {
            unwrap_bin(call(
                "cipher",
                &[a(mode), b(key), b(iv), b(data), a(enc), a(pad)],
            ))
        };
        let zero_iv = "00000000000000000000000000000000";
        let cbc_iv = "000102030405060708090a0b0c0d0e0f";
        assert_eq!(
            cipher("cbc", cbc_iv, pt, "true", "none"),
            h("7649abac8119b246cee98e9b12e9197d")
        );
        assert_eq!(
            cipher(
                "cbc",
                cbc_iv,
                "7649abac8119b246cee98e9b12e9197d",
                "false",
                "none"
            ),
            h(pt)
        );
        assert_eq!(
            cipher("ecb", zero_iv, pt, "true", "none"),
            h("3ad77bb40d7a3660a89ecaf32466ef97")
        );
        assert_eq!(
            cipher(
                "ctr",
                "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff",
                pt,
                "true",
                "none"
            ),
            h("874d6191b620e3261bef6864990db6ce")
        );
        // A short CTR input is not padded to a block.
        assert_eq!(
            cipher(
                "ctr",
                "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff",
                "6bc1bee2",
                "true",
                "none"
            ),
            h("874d6191")
        );
    }

    #[test]
    fn aes_padding_round_trips_and_rejects_bad_padding() {
        let key = [7u8; 16];
        let iv = [9u8; 16];
        let sealed = unwrap_bin(call(
            "cipher",
            &[
                a("cbc"),
                raw(&key),
                raw(&iv),
                raw(b"abc"),
                a("true"),
                a("pkcs7"),
            ],
        ));
        assert_eq!(sealed.len(), 16);
        let opened = unwrap_bin(call(
            "cipher",
            &[
                a("cbc"),
                raw(&key),
                raw(&iv),
                raw(&sealed),
                a("false"),
                a("pkcs7"),
            ],
        ));
        assert_eq!(opened, b"abc");
        let zero = unwrap_bin(call(
            "cipher",
            &[
                a("cbc"),
                raw(&key),
                raw(&iv),
                raw(b"abc"),
                a("true"),
                a("zero"),
            ],
        ));
        assert_eq!(zero.len(), 16);
        let bad = call(
            "cipher",
            &[
                a("cbc"),
                raw(&key),
                raw(&iv),
                raw(&[1u8; 16]),
                a("false"),
                a("pkcs7"),
            ],
        );
        assert!(matches!(bad, Out::Fail(_)), "{bad:?}");
        let short_key = call(
            "cipher",
            &[
                a("cbc"),
                raw(&key[..5]),
                raw(&iv),
                raw(b"abc"),
                a("true"),
                a("none"),
            ],
        );
        assert_eq!(short_key, Out::Fail("Bad key size"));
        let short_iv = call(
            "cipher",
            &[
                a("cbc"),
                raw(&key),
                raw(&iv[..5]),
                raw(b"abc"),
                a("true"),
                a("none"),
            ],
        );
        assert_eq!(short_iv, Out::Fail("Bad iv size"));
    }

    #[allow(clippy::too_many_arguments)]
    fn aead_args(
        cipher: &str,
        key: &str,
        iv: &str,
        data: &str,
        aad: &str,
        tag_len: i64,
        enc: &str,
        tag: &str,
    ) -> Vec<Item> {
        vec![
            a(cipher),
            b(key),
            b(iv),
            b(data),
            b(aad),
            Item::Int(tag_len),
            a(enc),
            b(tag),
        ]
    }

    #[test]
    fn gcm_matches_the_specification_test_cases() {
        let out = call(
            "aead",
            &aead_args(
                "aes_gcm",
                "00000000000000000000000000000000",
                "000000000000000000000000",
                "00000000000000000000000000000000",
                "",
                16,
                "true",
                "",
            ),
        );
        assert_eq!(
            out,
            Out::Bins(vec![
                h("0388dace60b6a392f328c2b971b2fe78"),
                h("ab6e47d42cec13bdf53a67b21257bddf")
            ])
        );

        let (key, iv) = (
            "feffe9928665731c6d6a8f9467308308",
            "cafebabefacedbaddecaf888",
        );
        let pt = "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39";
        let aad = "feedfacedeadbeeffeedfacedeadbeefabaddad2";
        let ct = "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091";
        let tag = "5bc94fbc3221a5db94fae95ae7121a47";
        let sealed = call(
            "aead",
            &aead_args("aes_gcm", key, iv, pt, aad, 16, "true", ""),
        );
        assert_eq!(sealed, Out::Bins(vec![h(ct), h(tag)]));
        let opened = call(
            "aead",
            &aead_args("aes_gcm", key, iv, ct, aad, 0, "false", tag),
        );
        assert_eq!(opened, Out::Bin(h(pt)));
        // A shorter tag is checked against the prefix of the full one; the next call flips its last byte.
        let short = call(
            "aead",
            &aead_args("aes_gcm", key, iv, ct, aad, 0, "false", &tag[..16]),
        );
        assert_eq!(short, Out::Bin(h(pt)));
        let wrong = call(
            "aead",
            &aead_args(
                "aes_gcm",
                key,
                iv,
                ct,
                aad,
                0,
                "false",
                "5bc94fbc3221a5db94fae95ae7121a48",
            ),
        );
        assert_eq!(wrong, Out::ErrorAtom);
        let wrong_short = call(
            "aead",
            &aead_args("aes_gcm", key, iv, ct, aad, 0, "false", "5bc94fbc3221a5dc"),
        );
        assert_eq!(wrong_short, Out::ErrorAtom);
    }

    #[test]
    fn chacha20_poly1305_matches_rfc8439() {
        let key = "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f";
        let iv = "070000004041424344454647";
        let aad = "50515253c0c1c2c3c4c5c6c7";
        let pt = hex_of(b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.");
        let ct = "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b6116";
        let tag = "1ae10b594f09e26a7e902ecbd0600691";
        let sealed = call(
            "aead",
            &aead_args("chacha20_poly1305", key, iv, &pt, aad, 16, "true", ""),
        );
        assert_eq!(sealed, Out::Bins(vec![h(ct), h(tag)]));
        let opened = call(
            "aead",
            &aead_args("chacha20_poly1305", key, iv, ct, aad, 0, "false", tag),
        );
        assert_eq!(opened, Out::Bin(h(&pt)));
    }

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn eddsa_matches_rfc8032() {
        let cases = [
            ("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", "", "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"),
            ("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb", "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c", "72", "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"),
        ];
        for (seed, public, msg, sig) in cases {
            assert_eq!(unwrap_bin(call("eddsa_sign", &[b(msg), b(seed)])), h(sig));
            assert_eq!(
                call("from_private", &[a("ed25519"), b(seed)]),
                Out::Bins(vec![h(public), h(seed)])
            );
            assert_eq!(
                call("eddsa_verify", &[b(msg), b(sig), b(public)]),
                Out::Bool(true)
            );
            assert_eq!(
                call("eddsa_verify", &[b("ff"), b(sig), b(public)]),
                Out::Bool(false)
            );
        }
    }

    #[test]
    fn x25519_matches_rfc7748() {
        let alice = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
        let bob_pub = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
        assert_eq!(
            call("from_private", &[a("x25519"), b(alice)]),
            Out::Bins(vec![
                h("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"),
                h(alice)
            ])
        );
        let shared = unwrap_bin(call("dh", &[a("x25519"), b(bob_pub), b(alice)]));
        assert_eq!(
            shared,
            h("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742")
        );
    }

    #[test]
    fn ecdh_p256_matches_the_cavs_vector() {
        let d = "7d7dc5f71eb29ddaf80d6214632eeae03d9058af1fb6d22ed80badb62bc1a534";
        let peer = "04700c48f77f56584c5cc632ca65640db91b6bacce3a4df6b42ce7cc838833d287db71e509e3fd9b060ddb20ba5c51dcc5948d46fbf640dfe0441782cab85fa4ac";
        let z = unwrap_bin(call("dh", &[a("secp256r1"), b(peer), b(d)]));
        assert_eq!(
            z,
            h("46fc62106420ff012e54a434fbdd2d25ccc5852060561e68040dd7778997bd7b")
        );
        let public = "04ead218590119e8876b29146ff89ca61770c4edbbf97d38ce385ed281d8a6b23028af61281fd35e2fa7002523acc85a429cb06ee6648325389f59edfce1405141";
        assert_eq!(
            call("from_private", &[a("secp256r1"), b(d)]),
            Out::Bins(vec![h(public), h(d)])
        );
        let off_curve = call("dh", &[a("secp256r1"), b("0400"), b(d)]);
        assert!(matches!(off_curve, Out::Fail(_)));
    }

    /// OTP 29.1.3 ecdh.c imports the peer (line 80) before it builds the private
    /// key (line 100), so a bad peer wins over an overlength private scalar.
    #[test]
    fn ecdh_reports_a_bad_peer_before_an_overlength_private_scalar() {
        let overlength = "01".repeat(33);
        assert_eq!(
            call("dh", &[a("secp256r1"), b("0400"), b(&overlength)]),
            Out::Fail("Can't do peer fromdata")
        );
    }

    /// DER for an ECDSA signature from the r and s of RFC 6979.
    fn der_sig(r: &str, s: &str) -> Vec<u8> {
        let int = |x: &str| {
            let mut v = h(x);
            if v[0] & 0x80 != 0 {
                v.insert(0, 0);
            }
            let mut out = vec![2, v.len() as u8];
            out.extend(v);
            out
        };
        let body: Vec<u8> = [int(r), int(s)].concat();
        let mut out = vec![0x30, body.len() as u8];
        out.extend(body);
        out
    }

    #[test]
    fn ecdsa_p256_verifies_rfc6979_and_round_trips() {
        let private = "c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721";
        let public = "0460fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb67903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299";
        let sig = der_sig(
            "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
            "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8",
        );
        let verify = |msg: &[u8], sig: &[u8]| {
            call(
                "ecdsa_verify",
                &[a("sha256"), a("secp256r1"), raw(msg), raw(sig), b(public)],
            )
        };
        assert_eq!(verify(b"sample", &sig), Out::Bool(true));
        assert_eq!(verify(b"Sample", &sig), Out::Bool(false));
        let mine = unwrap_bin(call(
            "ecdsa_sign",
            &[a("sha256"), a("secp256r1"), raw(b"sample"), b(private)],
        ));
        assert_eq!(verify(b"sample", &mine), Out::Bool(true));
        let bad_key = call(
            "ecdsa_verify",
            &[
                a("sha256"),
                a("secp256r1"),
                raw(b"sample"),
                raw(&sig),
                b("0401"),
            ],
        );
        assert_eq!(bad_key, Out::Fail("Couldn't get ECDSA public key"));
    }

    #[test]
    fn ecdsa_signs_with_every_sha2_digest_on_every_curve() {
        for (curve, dig) in [
            ("secp256r1", "sha256"),
            ("secp384r1", "sha384"),
            ("secp521r1", "sha512"),
            ("secp521r1", "sha256"),
            ("secp256r1", "sha512"),
            ("secp384r1", "sha256"),
        ] {
            let Out::Bins(pair) = call("generate", &[a(curve)]) else {
                panic!("generate {curve}")
            };
            let sig = unwrap_bin(call(
                "ecdsa_sign",
                &[a(dig), a(curve), raw(b"m"), raw(&pair[1])],
            ));
            let ok = call(
                "ecdsa_verify",
                &[a(dig), a(curve), raw(b"m"), raw(&sig), raw(&pair[0])],
            );
            assert_eq!(ok, Out::Bool(true), "{curve} {dig}");
            let no = call(
                "ecdsa_verify",
                &[a(dig), a(curve), raw(b"n"), raw(&sig), raw(&pair[0])],
            );
            assert_eq!(no, Out::Bool(false), "{curve} {dig}");
        }
        let unknown = call(
            "ecdsa_sign",
            &[a("md5"), a("secp256r1"), raw(b"m"), raw(&[1u8; 32])],
        );
        assert_eq!(unknown, Out::Fail("Bad digest type"));
    }

    #[test]
    fn rsa_signs_and_verifies_pkcs1_and_pss() {
        let Out::Bins(key) = call("rsa_generate", &[Item::Int(2048), b("010001")]) else {
            panic!("generate")
        };
        assert_eq!(key.len(), 8);
        assert_eq!(key[0], vec![1, 0, 1]);
        assert_eq!(key[1].len(), 256);
        let key_args = |head: Vec<Item>| -> Vec<Item> {
            head.into_iter().chain(key.iter().map(|k| raw(k))).collect()
        };
        for padding in ["pkcs1", "pss"] {
            for dig in ["sha256", "sha384", "sha512"] {
                let sig = unwrap_bin(call(
                    "rsa_sign",
                    &key_args(vec![a(padding), a(dig), Item::Int(-1), raw(b"m")]),
                ));
                assert_eq!(sig.len(), 256);
                let verify = |msg: &[u8], sig: &[u8]| {
                    call(
                        "rsa_verify",
                        &[
                            a(padding),
                            a(dig),
                            Item::Int(-1),
                            raw(msg),
                            raw(sig),
                            raw(&key[0]),
                            raw(&key[1]),
                        ],
                    )
                };
                assert_eq!(verify(b"m", &sig), Out::Bool(true), "{padding} {dig}");
                assert_eq!(verify(b"n", &sig), Out::Bool(false), "{padding} {dig}");
            }
        }
        assert_eq!(
            call("rsa_generate", &[Item::Int(1000), b("010001")]),
            Out::Fail("Bad modulus size")
        );
    }

    /// Wycheproof (C2SP, testvectors_v1) rsa_signature_2048_sha256_test.json and
    /// rsa_pss_2048_sha256_mgf1_32_test.json share this 2048-bit key. Cases
    /// tcId 2 are valid signatures; tcId 9 (BER-encoded padding) and tcId 62
    /// (modified hash byte) are invalid ones.
    #[test]
    fn rsa_wycheproof_known_answers() {
        let n = "a2b451a07d0aa5f96e455671513550514a8a5b462ebef717094fa1fee82224e637f9746d3f7cafd31878d80325b6ef5a1700f65903b469429e89d6eac8845097b5ab393189db92512ed8a7711a1253facd20f79c15e8247f3d3e42e46e48c98e254a2fe9765313a03eff8f17e1a029397a1fa26a8dce26f490ed81299615d9814c22da610428e09c7d9658594266f5c021d0fceca08d945a12be82de4d1ece6b4c03145b5d3495d4ed5411eb878daf05fd7afc3e09ada0f1126422f590975a1969816f48698bcbba1b4d9cae79d460d8f9f85e7975005d9bc22c4e5ac0f7c1a45d12569a62807d3b9a02e5a530e773066f453d1f5b4c2e9cf7820283f742b9d5";
        let verify = |padding: &str, salt: i64, msg: &str, sig: &str| {
            call(
                "rsa_verify",
                &[
                    a(padding),
                    a("sha256"),
                    Item::Int(salt),
                    b(msg),
                    b(sig),
                    b("010001"),
                    b(n),
                ],
            )
        };
        assert_eq!(verify("pkcs1", -1, "0000000000000000000000000000000000000000", "8a1b220cb2ab415dc760eb7f5bb10335a3cca269d7dbbf7d0962ba79f9cf7b43a5fc09c99a1584f07403473d6c189a836897a5b6f8ea9fa22d601e6ba5f7411fe27c638b81b1a22363583a80fce8c7df3e40fb51bd0e60d0a6653f79f3bcb7ec3e9dc14cfb5b31ab1735bca692d50ac03f979dda92747c6430f8045efa3513ba6e0ce3e9e35570e1c30c8ebe589b44192e1344ca83dfa576fc6fdc7bf1cd7cee875b001c8c02ce8d602769e4bd9d241c4857182a0089a8b67644e73eef105c550efa47a40874289395ac0c4e02fd4ba98e130a4c2d1b95521c6af4a002ac3bdc6e52122ae4c08cc3da1c896e059acbddec574ac0432f6103dd97273d8803c102"), Out::Bool(true));
        assert_eq!(verify("pkcs1", -1, "313233343030", "8a0e82d4f334aca72a718b6f8f643f69c6048d619d5eba71263a5d2d3ac7a7af133b780c7595ca2c982c006e861948f543cd0210c758691f9626842c25de2843ea314ca8eff285d47e0cffa54180af416004017034962a80a5959c3d3f1bfc154a4824462a93c014f6dfe920824f414a6e30e0e5944d480b99949ec7bf64c4a7461575933b17d7d6b0178b5192392ace3ed8469e8ac1dacae51ad5d3ad73dcb213e056d04596e64d8c0703def3110c7cecc93ba8ac8059f0f3d66b89d8712c62b41d407e4b4a104f4569558b0290c213cad6d0653898b9df8f4a453ab07d13bfb7598d505abbd0c4987e4f1ac66e1a523e113e370ab7cf990f0cc63f50f4f0a4"), Out::Bool(false));
        assert_eq!(verify("pss", 32, "0000000000000000000000000000000000000000", "0658c68fe0895646056d9bca422a64fe48813b4e14f0c8c4122e56d345b6813dc6286ffde014617e351c7af0a0d2c0f285def79cb734e1e055a25fa6fddc1c07da17b4b235c637413b1849c24311fa72331f4c0458c364a4916de8619b884d7e37288fad12926fc091f4851686a04fd0a504dbce3db370663a6ea6128fea86c2ca94c63e0d34d7f2c845b5d71d9a5e544451f524a451acb85c49bba7864e0a34a48613a819caf3dfd0d510c940f1df21c3373915be1f3509a557fa4d5a4e9f273e85467961133e2482c0907386454228fb0246638616fc31bbb6fa7c2361b8035994eec69a923f4c0bb0ba8696dfe8b1400c2398d7b343fdf498b1116c8de602"), Out::Bool(true));
        assert_eq!(verify("pss", -1, "0000000000000000000000000000000000000000", "0658c68fe0895646056d9bca422a64fe48813b4e14f0c8c4122e56d345b6813dc6286ffde014617e351c7af0a0d2c0f285def79cb734e1e055a25fa6fddc1c07da17b4b235c637413b1849c24311fa72331f4c0458c364a4916de8619b884d7e37288fad12926fc091f4851686a04fd0a504dbce3db370663a6ea6128fea86c2ca94c63e0d34d7f2c845b5d71d9a5e544451f524a451acb85c49bba7864e0a34a48613a819caf3dfd0d510c940f1df21c3373915be1f3509a557fa4d5a4e9f273e85467961133e2482c0907386454228fb0246638616fc31bbb6fa7c2361b8035994eec69a923f4c0bb0ba8696dfe8b1400c2398d7b343fdf498b1116c8de602"), Out::Bool(true));
        assert_eq!(verify("pss", -2, "0000000000000000000000000000000000000000", "0658c68fe0895646056d9bca422a64fe48813b4e14f0c8c4122e56d345b6813dc6286ffde014617e351c7af0a0d2c0f285def79cb734e1e055a25fa6fddc1c07da17b4b235c637413b1849c24311fa72331f4c0458c364a4916de8619b884d7e37288fad12926fc091f4851686a04fd0a504dbce3db370663a6ea6128fea86c2ca94c63e0d34d7f2c845b5d71d9a5e544451f524a451acb85c49bba7864e0a34a48613a819caf3dfd0d510c940f1df21c3373915be1f3509a557fa4d5a4e9f273e85467961133e2482c0907386454228fb0246638616fc31bbb6fa7c2361b8035994eec69a923f4c0bb0ba8696dfe8b1400c2398d7b343fdf498b1116c8de602"), Out::Fail("Bad salt length"));
        assert_eq!(verify("pss", 20, "0000000000000000000000000000000000000000", "0658c68fe0895646056d9bca422a64fe48813b4e14f0c8c4122e56d345b6813dc6286ffde014617e351c7af0a0d2c0f285def79cb734e1e055a25fa6fddc1c07da17b4b235c637413b1849c24311fa72331f4c0458c364a4916de8619b884d7e37288fad12926fc091f4851686a04fd0a504dbce3db370663a6ea6128fea86c2ca94c63e0d34d7f2c845b5d71d9a5e544451f524a451acb85c49bba7864e0a34a48613a819caf3dfd0d510c940f1df21c3373915be1f3509a557fa4d5a4e9f273e85467961133e2482c0907386454228fb0246638616fc31bbb6fa7c2361b8035994eec69a923f4c0bb0ba8696dfe8b1400c2398d7b343fdf498b1116c8de602"), Out::Bool(false));
        assert_eq!(verify("pss", 32, "313233343030", "67d1d1c0a398148625317c3f5e44b738bdf461c27a59594b39ebb2aebef233c7809379e54411411b82d2e7ac88f989b58373d532c758baea121878ce9759441738d121881c1fa2d04421f02dd565b12770d844611ed1873a0b64d822709a6b78d6d3892b294404bce6711001d6c3a54546c76a1d17819674b0be904497a233b466fe4becc832dee740f9ab79e5b9f5db0b0f9aac0084ba05cebf42303b5ca2ad95e3d61b29ed6475545c02e93e7b0e118af92f5cddb1faeb2cbc23c9e69c120e29df7fe31991e887b3b29e77688c60e80be65cccf3d7861a7a14c39e6a6e5645568e2cc5e4a17b75db1dd415aadb45e112a9b582b2ff6e82a43d7a7347b7b56d"), Out::Bool(false));
    }

    /// Review decision: ChaCha20-Poly1305 takes the full 16-byte tag in both
    /// directions, since aws-lc-rs cannot open what a short seal produces. OTP
    /// itself accepts shorter tags, so this is a stated difference.
    #[test]
    fn chacha20_poly1305_refuses_short_tags_both_ways() {
        let key = "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f";
        let iv = "070000004041424344454647";
        let seal = |len| {
            call(
                "aead",
                &aead_args("chacha20_poly1305", key, iv, "00", "", len, "true", ""),
            )
        };
        assert_eq!(seal(8), Out::Fail("Can't get Tag"));
        assert!(matches!(seal(16), Out::Bins(_)));
        let open = call(
            "aead",
            &aead_args(
                "chacha20_poly1305",
                key,
                iv,
                "00",
                "",
                0,
                "false",
                "0011223344556677",
            ),
        );
        assert_eq!(open, Out::Fail("Bad tag"));
    }

    #[test]
    fn hash_equals_and_exor() {
        assert_eq!(call("equals", &[b("0102"), b("0102")]), Out::Bool(true));
        assert_eq!(call("equals", &[b("0102"), b("0103")]), Out::Bool(false));
        assert_eq!(call("equals", &[b("01"), b("0102")]), Out::Bool(false));
        assert_eq!(call("exor", &[b("0102"), b("0303")]), Out::Bin(vec![2, 1]));
        assert!(matches!(call("exor", &[b("01"), b("0303")]), Out::Fail(_)));
    }
}
