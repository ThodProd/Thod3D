use anyhow::{Context, Result};
use axum::{
    body::Body,
    http::{header, HeaderValue, StatusCode},
    response::Response,
    Router,
};
use axum_server::{tls_rustls::RustlsConfig, Handle};
use sha2::{Digest, Sha256};
use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener},
    time::Duration,
};

pub(super) struct Tls {
    pub domain: String,
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}

impl Tls {
    pub fn fingerprint(&self) -> Result<String> {
        let leaf = rustls_pemfile::certs(&mut self.cert.as_slice())
            .next()
            .context("В PEM отсутствует сертификат")??;
        Ok(format!("{:x}", Sha256::digest(leaf)))
    }
}

pub(super) struct Transport {
    runtime: Option<tokio::runtime::Runtime>,
    shutdown: Handle<SocketAddr>,
}

impl Transport {
    pub fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .thread_name("thodscan-http")
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
            shutdown: Handle::new(),
        })
    }

    pub fn listen(&self, listener: TcpListener, tls: Option<Tls>, router: Router) -> Result<()> {
        let runtime = self.runtime.as_ref().unwrap();
        let shutdown = self.shutdown.clone();
        let service = router.into_make_service();
        let _runtime_guard = runtime.enter();
        if let Some(tls) = tls {
            let config = runtime
                .block_on(RustlsConfig::from_pem(tls.cert, tls.key))
                .context("Не удалось загрузить сертификат HTTPS")?;
            let server = axum_server::from_tcp_rustls(listener, config)?.handle(shutdown);
            runtime.spawn(server.serve(service));
        } else {
            let server = axum_server::from_tcp(listener)?.handle(shutdown);
            runtime.spawn(server.serve(service));
        }
        Ok(())
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.shutdown.shutdown();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

pub(super) fn listener(ip: Ipv4Addr) -> Result<TcpListener> {
    let listener = TcpListener::bind((ip, 0)).context("Не удалось запустить локальный сервер")?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub(super) fn token() -> Result<String> {
    let mut random = [0u8; 20];
    getrandom::fill(&mut random)
        .map_err(|err| anyhow::anyhow!("Не удалось создать токен сессии: {err}"))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn response(code: u16, kind: &'static str, body: impl Into<Body>) -> Response {
    let mut response = Response::new(body.into());
    *response.status_mut() = StatusCode::from_u16(code).unwrap();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
