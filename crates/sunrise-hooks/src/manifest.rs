use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sunrise_abi::{LOCATOR_SCHEMA_VERSION, LocatorTable, SignedFallbackManifest};

use crate::error::HooksError;

const MANIFEST_DOMAIN_PREFIX: &[u8] = b"sunrise-fallback-manifest-v1\0";

pub fn canonical_manifest_payload(
    image_sha256: &str,
    schema_version: u32,
    issued_at_unix: u64,
    locators: &LocatorTable,
) -> Result<Vec<u8>, HooksError> {
    let locators_json = serde_json::to_vec(locators)
        .map_err(|e| HooksError::ManifestVerification(e.to_string()))?;
    let mut buf = Vec::with_capacity(
        MANIFEST_DOMAIN_PREFIX.len() + image_sha256.len() + 16 + locators_json.len(),
    );
    buf.extend_from_slice(MANIFEST_DOMAIN_PREFIX);
    buf.extend_from_slice(image_sha256.to_ascii_lowercase().as_bytes());
    buf.push(0);
    buf.extend_from_slice(&schema_version.to_le_bytes());
    buf.extend_from_slice(&issued_at_unix.to_le_bytes());
    buf.extend_from_slice(&locators_json);
    Ok(buf)
}

pub fn sign_fallback_manifest(
    image_sha256: impl Into<String>,
    issued_at_unix: u64,
    locators: LocatorTable,
    signing_key: &SigningKey,
) -> Result<SignedFallbackManifest, HooksError> {
    let image_sha256 = image_sha256.into().to_ascii_lowercase();
    let payload = canonical_manifest_payload(
        &image_sha256,
        LOCATOR_SCHEMA_VERSION,
        issued_at_unix,
        &locators,
    )?;
    let sig = signing_key.sign(&payload);
    Ok(SignedFallbackManifest {
        image_sha256,
        schema_version: LOCATOR_SCHEMA_VERSION,
        issued_at_unix,
        locators,
        signature_hex: hex::encode(sig.to_bytes()),
    })
}

pub fn verify_fallback_manifest(
    manifest_bytes: &[u8],
    expected_sha256: &str,
    pubkey_bytes: &[u8; 32],
) -> Result<LocatorTable, HooksError> {
    let manifest: SignedFallbackManifest = serde_json::from_slice(manifest_bytes)
        .map_err(|e| HooksError::ManifestVerification(format!("invalid json: {e}")))?;

    if manifest.schema_version != LOCATOR_SCHEMA_VERSION {
        return Err(HooksError::ManifestVerification(format!(
            "schema version mismatch: got {}, expected {}",
            manifest.schema_version, LOCATOR_SCHEMA_VERSION
        )));
    }
    if !manifest.image_sha256.eq_ignore_ascii_case(expected_sha256) {
        return Err(HooksError::ManifestVerification(
            "image sha256 mismatch".to_owned(),
        ));
    }
    let sig_bytes = hex::decode(&manifest.signature_hex)
        .map_err(|e| HooksError::ManifestVerification(format!("invalid signature hex: {e}")))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| HooksError::ManifestVerification("signature must be 64 bytes".to_owned()))?;
    let signature = Signature::from_bytes(&sig_arr);
    let verifying_key = VerifyingKey::from_bytes(pubkey_bytes)
        .map_err(|e| HooksError::ManifestVerification(format!("invalid public key: {e}")))?;
    let payload = canonical_manifest_payload(
        &manifest.image_sha256,
        manifest.schema_version,
        manifest.issued_at_unix,
        &manifest.locators,
    )?;
    verifying_key
        .verify(&payload, &signature)
        .map_err(|_| HooksError::ManifestVerification("ed25519 signature invalid".to_owned()))?;
    Ok(manifest.locators)
}
