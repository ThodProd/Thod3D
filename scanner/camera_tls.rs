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
    #[cfg(test)]
    pub(super) fn loopback() -> Result<(Tls, Vec<u8>)> {
        let folder = tempfile::tempdir()?;
        let ip = Ipv4Addr::LOCALHOST;
        let cert = Self::prepare_at(ip, &folder.path().join("loopback.json"))?;
        let root = cert.root.clone();
        Ok((cert.tls(ip), root))
    }

    fn load(path: &std::path::Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let certificate: Self = serde_json::from_slice(&bytes).ok()?;
        (certificate.expiry > OffsetDateTime::now_utc().unix_timestamp()).then_some(certificate)
    }

    pub fn prepare(ip: Ipv4Addr) -> Result<Self> {
        Self::prepare_at(ip, &folder().join(format!("{ip}.json")))
    }

    fn prepare_at(ip: Ipv4Addr, path: &std::path::Path) -> Result<Self> {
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

    pub fn export(&self, file: PathBuf, ios: bool) -> Result<()> {
        if !ios {
            return Ok(fs::write(file, &self.root)?);
        }
        use base64::{engine::general_purpose::STANDARD, Engine};
        let certificate = STANDARD.encode(&self.root);
        let profile = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>PayloadType</key><string>Configuration</string>
  <key>PayloadVersion</key><integer>1</integer>
  <key>PayloadIdentifier</key><string>com.thodprod.thod3d.camera</string>
  <key>PayloadUUID</key><string>CF0836F2-CD3D-44A5-BB74-3A628A515C7C</string>
  <key>PayloadDisplayName</key><string>Thod3D Camera</string>
  <key>PayloadContent</key><array><dict>
    <key>PayloadType</key><string>com.apple.security.root</string>
    <key>PayloadVersion</key><integer>1</integer>
    <key>PayloadIdentifier</key><string>com.thodprod.thod3d.camera.root</string>
    <key>PayloadUUID</key><string>65DE5984-7DF5-43BB-9781-CB0C09D62C62</string>
    <key>PayloadDisplayName</key><string>Thod3D Camera CA</string>
    <key>PayloadContent</key><data>{certificate}</data>
  </dict></array>
</dict></plist>"#
        );
        Ok(fs::write(file, profile)?)
    }

    pub fn tls(self, ip: Ipv4Addr) -> Tls {
        Tls {
            domain: ip.to_string(),
            cert: self.leaf.into_bytes(),
            key: self.key.into_bytes(),
        }
    }
}

fn folder() -> PathBuf {
    crate::project_file::data_dir().join("camera-https")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::tls::{Certificate, RootCerts, TlsConfig};

    #[test]
    fn generated_certificate_is_reused_and_accepts_trusted_local_https() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("loopback.json");
        let ip = Ipv4Addr::LOCALHOST;
        let first = LocalCertificate::prepare_at(ip, &path)?;
        let certificate = LocalCertificate::prepare_at(ip, &path)?;
        assert_eq!(first.root, certificate.root);
        let roots =
            RootCerts::new_with_certs(&[Certificate::from_der(&certificate.root).to_owned()]);
        let tls = TlsConfig::builder().root_certs(roots).build();
        let agent: ureq::Agent = ureq::Agent::config_builder().tls_config(tls).build().into();
        let session = super::super::server::Session::start(
            ip,
            Some(certificate.tls(ip)),
            eframe::egui::Context::default(),
        )?;
        assert!(ureq::get(format!("{}status", session.address()))
            .call()?
            .status()
            .is_success());
        assert!(agent
            .get(format!(
                "{}status",
                session.browser_camera().unwrap()
            ))
            .call()?
            .status()
            .is_success());
        Ok(())
    }
}
