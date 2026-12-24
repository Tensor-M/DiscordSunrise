use std::sync::Arc;

use dashmap::DashMap;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, PKCS_ECDSA_P256_SHA256,
    SanType,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use sha2::{Digest, Sha256};

use crate::error::DataError;

pub const ALLOWED_PROXY_HOSTS: &[&str] = &[
    "discord.com",
    "discordapp.com",
    "discord.gg",
    "cdn.discordapp.com",
    "gateway.discord.gg",
];

pub fn normalize_dns_host(host: &str) -> String {
    let trimmed = host.trim();
    let stripped = if trimmed.ends_with("..") {
        trimmed
    } else {
        trimmed.strip_suffix('.').unwrap_or(trimmed)
    };
    stripped.to_ascii_lowercase()
}

pub fn is_valid_dns_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    for label in host.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return false;
        }
        if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
            return false;
        }
    }
    matches!(ServerName::try_from(host), Ok(ServerName::DnsName(_)))
}

pub fn is_allowed_proxy_host(host: &str) -> bool {
    if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let normalized = normalize_dns_host(host);
    if !is_valid_dns_hostname(&normalized) || normalized.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    ALLOWED_PROXY_HOSTS.iter().any(|allowed| {
        normalized == *allowed || normalized.ends_with(&format!(".{allowed}"))
    })
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

pub struct LeafCertBundle {
    pub host: String,
    pub cert_chain_der: Vec<CertificateDer<'static>>,
    pub private_key_der: Vec<u8>,
    pub leaf_sha256: [u8; 32],
    pub server_config: Arc<ServerConfig>,
}

pub struct EphemeralCa {
    ca_params: CertificateParams,
    ca_key: KeyPair,
    ca_cert_der: Vec<u8>,
    ca_cert_pem: String,
    ca_sha256: [u8; 32],
    ca_sha256_hex: String,
    leaf_cache: DashMap<String, Arc<LeafCertBundle>>,
}

impl EphemeralCa {
    pub fn generate() -> Result<Self, DataError> {
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|err| DataError::Tls(err.to_string()))?;
        let mut ca_params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "DiscordSunrise Loopback CA");
        dn.push(DnType::OrganizationName, "DiscordSunrise");
        ca_params.distinguished_name = dn;
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca_params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        ca_params.name_constraints = Some(NameConstraints {
            permitted_subtrees: ALLOWED_PROXY_HOSTS
                .iter()
                .map(|host| GeneralSubtree::DnsName((*host).to_string()))
                .collect(),
            excluded_subtrees: Vec::new(),
        });

        let ca_cert = ca_params
            .self_signed(&ca_key)
            .map_err(|err| DataError::Tls(err.to_string()))?;
        let ca_cert_der = ca_cert.der().to_vec();
        let ca_cert_pem = ca_cert.pem();
        let ca_sha256 = sha256_bytes(&ca_cert_der);
        let ca_sha256_hex = hex::encode(ca_sha256);

        Ok(Self {
            ca_params,
            ca_key,
            ca_cert_der,
            ca_cert_pem,
            ca_sha256,
            ca_sha256_hex,
            leaf_cache: DashMap::new(),
        })
    }

    pub fn permitted_dns_names(&self) -> &[&'static str] {
        ALLOWED_PROXY_HOSTS
    }

    pub fn ca_cert_der(&self) -> &[u8] {
        &self.ca_cert_der
    }

    pub fn ca_cert_pem(&self) -> &str {
        &self.ca_cert_pem
    }

    pub fn ca_thumbprint_sha256(&self) -> [u8; 32] {
        self.ca_sha256
    }

    pub fn ca_thumbprint_hex(&self) -> &str {
        &self.ca_sha256_hex
    }

    pub fn matches_thumbprint(&self, thumbprint: &[u8; 32]) -> bool {
        let mut diff = 0u8;
        for (a, b) in self.ca_sha256.iter().zip(thumbprint.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    pub fn matches_cert_der(&self, cert_der: &[u8]) -> bool {
        let digest = sha256_bytes(cert_der);
        self.matches_thumbprint(&digest)
    }

    pub fn name_constraints(&self) -> Option<&NameConstraints> {
        self.ca_params.name_constraints.as_ref()
    }

    pub fn issue_leaf_for_host(&self, host: &str) -> Result<Arc<LeafCertBundle>, DataError> {
        let normalized = normalize_dns_host(host);
        if !is_allowed_proxy_host(host) {
            return Err(DataError::DisallowedHost(normalized));
        }
        if let Some(cached) = self.leaf_cache.get(&normalized) {
            return Ok(Arc::clone(&cached));
        }
        let bundle = Arc::new(self.mint_leaf_internal(&normalized)?);
        self.leaf_cache.insert(normalized, Arc::clone(&bundle));
        Ok(bundle)
    }

    pub fn issue_loopback_test_leaf(&self, host: &str) -> Result<Arc<LeafCertBundle>, DataError> {
        let normalized = normalize_dns_host(host);
        if !is_allowed_proxy_host(host) {
            return Err(DataError::DisallowedHost(normalized));
        }
        self.issue_leaf_for_host(&normalized)
    }

    fn mint_leaf_internal(&self, normalized_host: &str) -> Result<LeafCertBundle, DataError> {
        if !is_valid_dns_hostname(normalized_host) {
            return Err(DataError::DisallowedHost(normalized_host.to_string()));
        }
        let dns_name = normalized_host
            .to_string()
            .try_into()
            .map_err(|_| DataError::DisallowedHost(normalized_host.to_string()))?;
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, normalized_host);
        params.distinguished_name = dn;
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.subject_alt_names = vec![SanType::DnsName(dns_name)];

        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|err| DataError::Tls(err.to_string()))?;
        let issuer = Issuer::from_params(&self.ca_params, &self.ca_key);
        let leaf_cert = params
            .signed_by(&leaf_key, &issuer)
            .map_err(|err| DataError::Tls(err.to_string()))?;

        let leaf_der = leaf_cert.der().to_vec();
        let leaf_sha256 = sha256_bytes(&leaf_der);
        let private_key_der = leaf_key.serialize_der();

        let cert_chain_der = vec![
            CertificateDer::from(leaf_der),
            CertificateDer::from(self.ca_cert_der.clone()),
        ];
        #[allow(deprecated)]
        let mut server_config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|err| DataError::Tls(err.to_string()))?
        .with_no_client_auth()
        .with_single_cert(
            cert_chain_der.clone(),
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(private_key_der.clone())),
        )
        .map_err(|err| DataError::Tls(err.to_string()))?;
        server_config.alpn_protocols = vec![b"http/1.1".to_vec()];

        Ok(LeafCertBundle {
            host: normalized_host.to_string(),
            cert_chain_der,
            private_key_der,
            leaf_sha256,
            server_config: Arc::new(server_config),
        })
    }
}
