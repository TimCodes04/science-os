use fips204::ml_dsa_65;
use fips204::traits::{SerDes, Signer, Verifier};
use serde::{Deserialize, Serialize};

pub const PQ_ALGORITHM: &str = "ml-dsa-65";
pub const PQ_CONTEXT: &[u8] = b"science-os-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PqKeypair {
    pub algorithm: String,
    pub key_id: String,
    pub public_key_hex: String,
    pub secret_key_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PqSignature {
    pub algorithm: String,
    pub key_id: String,
    pub public_key_hex: String,
    pub signature_hex: String,
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    let trimmed = hex.trim();
    if trimmed.len() % 2 != 0 {
        return Err("Hex string must have even length".to_string());
    }
    let bytes = trimmed.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("Invalid hex byte: {}", b as char)),
    }
}

pub fn compute_key_id(public_key_bytes: &[u8]) -> String {
    let hash = blake3::hash(public_key_bytes).to_hex();
    hash[..16].to_string()
}

/// Generate a fresh NIST FIPS 204 ML-DSA-65 (post-quantum) keypair.
pub fn generate_keypair() -> Result<PqKeypair, String> {
    let (pk, sk) = ml_dsa_65::try_keygen().map_err(|e| format!("ML-DSA-65 keygen failed: {e}"))?;
    let pk_bytes = pk.into_bytes();
    let sk_bytes = sk.into_bytes();
    let key_id = compute_key_id(&pk_bytes);

    Ok(PqKeypair {
        algorithm: PQ_ALGORITHM.to_string(),
        key_id,
        public_key_hex: encode_hex(&pk_bytes),
        secret_key_hex: encode_hex(&sk_bytes),
    })
}

/// Sign a BLAKE3 commit digest with an ML-DSA-65 keypair.
pub fn sign_digest(digest_hex: &str, kp: &PqKeypair) -> Result<PqSignature, String> {
    if kp.algorithm != PQ_ALGORITHM {
        return Err(format!("Unsupported PQ algorithm: {}", kp.algorithm));
    }
    let sk_vec = decode_hex(&kp.secret_key_hex)?;
    let sk_arr: [u8; ml_dsa_65::SK_LEN] = sk_vec.try_into().map_err(|_| {
        format!(
            "Invalid ML-DSA-65 secret key length (expected {})",
            ml_dsa_65::SK_LEN
        )
    })?;
    let sk = ml_dsa_65::PrivateKey::try_from_bytes(sk_arr)
        .map_err(|e| format!("Invalid ML-DSA-65 secret key: {e}"))?;

    let sig_bytes = sk
        .try_sign(digest_hex.as_bytes(), PQ_CONTEXT)
        .map_err(|e| format!("ML-DSA-65 signing failed: {e}"))?;

    Ok(PqSignature {
        algorithm: PQ_ALGORITHM.to_string(),
        key_id: kp.key_id.clone(),
        public_key_hex: kp.public_key_hex.clone(),
        signature_hex: encode_hex(&sig_bytes),
    })
}

/// Verify an ML-DSA-65 post-quantum signature over a BLAKE3 commit digest.
pub fn verify_digest_signature(digest_hex: &str, sig: &PqSignature) -> Result<bool, String> {
    if sig.algorithm != PQ_ALGORITHM {
        return Ok(false);
    }
    let pk_vec = decode_hex(&sig.public_key_hex)?;
    if compute_key_id(&pk_vec) != sig.key_id {
        return Ok(false);
    }
    let pk_arr: [u8; ml_dsa_65::PK_LEN] = match pk_vec.try_into() {
        Ok(arr) => arr,
        Err(_) => return Ok(false),
    };
    let pk = match ml_dsa_65::PublicKey::try_from_bytes(pk_arr) {
        Ok(k) => k,
        Err(_) => return Ok(false),
    };

    let sig_vec = decode_hex(&sig.signature_hex)?;
    let sig_arr: [u8; ml_dsa_65::SIG_LEN] = match sig_vec.try_into() {
        Ok(arr) => arr,
        Err(_) => return Ok(false),
    };

    Ok(pk.verify(digest_hex.as_bytes(), &sig_arr, PQ_CONTEXT))
}

/// Generate a high-entropy personal bearer API token using OS CSPRNG entropy via FIPS 204 keygen + BLAKE3 KDF.
pub fn generate_api_token() -> Result<String, String> {
    let (_pk, sk) =
        ml_dsa_65::try_keygen().map_err(|e| format!("CSPRNG entropy generation failed: {e}"))?;
    let sk_bytes = sk.into_bytes();
    let derived = blake3::derive_key("science-os-bearer-token-v1", &sk_bytes);
    Ok(format!("scios_tok_{}", encode_hex(&derived)))
}

/// Hash a personal bearer API token using BLAKE3 for at-rest storage.
pub fn hash_api_token(token: &str) -> String {
    blake3::hash(token.trim().as_bytes()).to_hex().to_string()
}
