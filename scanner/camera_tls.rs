use super::transport::Tls;
use anyhow::Result;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use serde::{Deserialize, Serialize};
use std::{fs, net::Ipv4Addr, path::PathBuf};
use time::{Duration, OffsetDateTime};

#[derive(Serialize, Deserialize)]
pub(super) struct LocalCertificate {
    root: Vec<u8>,
    leaf: String,
    key: String,
    expiry: i64,
}

impl LocalCertificate {
    fn load(path: &std::path::Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let certificate: Self = serde_json::from_slice(&bytes).ok()?;
        (certificate.expiry > OffsetDateTime::now_utc().unix_timestamp()).then_some(certificate)
    }

    pub fn prepare(ip: Ipv4Addr) -> Result<Self> {
        Self::prepare_at(ip, &folder().join(format!("{ip}.json")))
    }

    pub(super) fn prepare_at(ip: Ipv4Addr, path: &std::path::Path) -> Result<Self> {
        if let Some(certificate) = Self::load(path) {
            return Ok(certificate);
        }
        let now = OffsetDateTime::now_utc();
        let mut root = CertificateParams::default();
        root.distinguished_name
            .push(DnType::CommonName, format!("Thod3D Camera · {ip}"));
        root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        root.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        root.not_before = now - Duration::days(1);
        root.not_after = now + Duration::days(366);
        // The issuer key is discarded after signing the certificate for this single IP.
        let issuer = CertifiedIssuer::self_signed(root, KeyPair::generate()?)?;
        let mut leaf = CertificateParams::new(vec![ip.to_string()])?;
        leaf.distinguished_name
            .push(DnType::CommonName, ip.to_string());
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.not_before = now - Duration::days(1);
        leaf.not_after = now + Duration::days(365);
        let key = KeyPair::generate()?;
        let certificate = Self {
            root: issuer.der().to_vec(),
            leaf: leaf.signed_by(&key, &issuer)?.pem(),
            key: key.serialize_pem(),
            expiry: leaf.not_after.unix_timestamp(),
        };
        let home = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Нет папки сертификата"))?;
        fs::create_dir_all(home)?;
        let mut temp = tempfile::NamedTempFile::new_in(home)?;
        serde_json::to_writer(&mut temp, &certificate)?;
        temp.persist(path)?;
        Ok(certificate)
    }

    #[cfg(test)]
    pub(super) fn root(&self) -> &[u8] {
        &self.root
    }

    pub fn tls(self) -> Tls {
        Tls {
            cert: self.leaf.into_bytes(),
            key: self.key.into_bytes(),
        }
    }
}

fn folder() -> PathBuf {
    crate::project_file::data_dir().join("camera-https")
}
