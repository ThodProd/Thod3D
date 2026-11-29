use super::{
    protocol::{self, Ack, Control, Hello, Kind, Packet, Resume, MAX_MESSAGE},
    worker::{Preview, Status, Worker},
};
use crate::scanner::transport::{self, Tls, Transport};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::{header, HeaderMap, HeaderValue},
    response::Response,
    routing::get,
    Router,
};
use eframe::egui;
use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;

pub struct Session {
    _transport: Transport,
    endpoint: Arc<Endpoint>,
    address: String,
}

struct Endpoint {
    worker: Worker,
    device: Mutex<Option<Hello>>,
    admission: Arc<Semaphore>,
    origin: String,
    socket_origin: String,
    launch: String,
    ctx: egui::Context,
}

impl Session {
    pub fn start(
        ip: Ipv4Addr,
        tls: Tls,
        roi_mm: f32,
        memory_mib: usize,
        ctx: egui::Context,
    ) -> Result<Self> {
        Self::listen(ip, Some(tls), roi_mm, memory_mib, ctx)
    }

    fn listen(
        ip: Ipv4Addr,
        tls: Option<Tls>,
        roi_mm: f32,
        memory_mib: usize,
        ctx: egui::Context,
    ) -> Result<Self> {
        ensure!(
            (80. ..=3000.).contains(&roi_mm) && (32..=512).contains(&memory_mib),
            "Недопустимый ROI или лимит памяти"
        );
        let listener = transport::listener(ip)?;
        let port = listener.local_addr()?.port();
        let token = transport::token()?;
        let path = format!("/s/{token}/");
        let origin = format!(
            "{}://{ip}:{port}",
            if tls.is_some() { "https" } else { "http" }
        );
        let socket_origin = format!("{}://{ip}:{port}", if tls.is_some() { "wss" } else { "ws" });
        let fingerprint = tls
            .as_ref()
            .map(Tls::fingerprint)
            .transpose()?
            .unwrap_or_default();
        let launch = format!(
            "thodscan://connect?host={ip}&amp;port={port}&amp;token={token}&amp;fp={fingerprint}"
        );
        let transport = Transport::new()?;
        let endpoint = Arc::new(Endpoint {
            worker: Worker::start(roi_mm, memory_mib * 1024 * 1024, ctx.clone())?,
            device: Mutex::new(None),
            admission: Arc::new(Semaphore::new(1)),
            origin,
            socket_origin,
            launch,
            ctx,
        });
        let address = format!("{}{path}", endpoint.origin);
        let router = Router::new()
            .route(&path, get(index))
            .route(&format!("{path}ws"), get(upgrade))
            .fallback(|| async { page(404, "Сессия недоступна") })
            .with_state(endpoint.clone());
        transport.listen(listener, tls, router)?;
        Ok(Self {
            _transport: transport,
            endpoint,
            address,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn iphone_link(&self) -> String {
        self.endpoint.launch.replace("&amp;", "&")
    }

    pub fn device(&self) -> Option<Hello> {
        self.endpoint.device.lock().unwrap().clone()
    }

    pub fn connected(&self) -> bool {
        self.endpoint.admission.available_permits() == 0
    }

    pub fn preview(&self, anchors: bool) -> Preview {
        self.endpoint.worker.preview(anchors)
    }

    pub fn control(&self, how: Control) -> Result<()> {
        self.endpoint.worker.control(how)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.endpoint.worker.shutdown();
    }
}

async fn index(State(endpoint): State<Arc<Endpoint>>) -> Response {
    let body = format!(
        "<!doctype html><html lang=ru><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\">+        <title>Thod3D</title><h1>Живое сканирование</h1>+        <p><a href=\"{}\">Открыть ThodScanner на iPhone</a></p>+        <p>Для съёмки нужен совместимый клиент с поддержкой глубины. Для захвата по фото выберите вкладку «По фото (COLMAP)» в Thod3D.</p></html>",
        endpoint.launch,
    );
    let mut reply = page(200, body);
    let csp = format!(
        "default-src 'self'; connect-src 'self' {}; frame-ancestors 'none'; base-uri 'none'",
        endpoint.socket_origin
    );
    reply.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp).unwrap(),
    );
    reply
}

fn page(status: u16, body: impl Into<axum::body::Body>) -> Response {
    transport::response(status, "text/html; charset=utf-8", body)
}

async fn upgrade(
    State(endpoint): State<Arc<Endpoint>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin.as_bytes() != endpoint.origin.as_bytes())
    {
        return page(403, "Запрос с другого сайта");
    }
    let Ok(permit) = endpoint.admission.clone().try_acquire_owned() else {
        return page(409, "Уже подключён телефон");
    };
    ws.max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE + 1024)
        .on_upgrade(move |mut socket| async move {
            {
                let _permit = permit;
                endpoint.ctx.request_repaint();
                let _ = connection(&endpoint, &mut socket).await;
            }
            endpoint.ctx.request_repaint();
        })
}

async fn connection(endpoint: &Endpoint, socket: &mut WebSocket) -> Result<()> {
    let first = receive(socket, Duration::from_secs(5)).await?;
    if let Err(error) = identify(endpoint, &first) {
        ack(socket, endpoint.worker.status(), Some(error.to_string())).await?;
        return Err(error);
    }
    let mut last_status = std::time::Instant::now();
    ack(socket, endpoint.worker.status(), None).await?;
    send_json(
        socket,
        Kind::Status,
        endpoint.worker.status().last_seq,
        &endpoint.worker.status(),
    )
    .await?;
    loop {
        let data = receive(socket, Duration::from_secs(25)).await?;
        let result = match Packet::decode(&data) {
            Ok(packet)
                if matches!(
                    packet.kind,
                    Kind::Pose
                        | Kind::Depth
                        | Kind::Keyframe
                        | Kind::MeshChunk
                        | Kind::Control
                        | Kind::Heartbeat
                ) =>
            {
                let offset = data.len() - packet.payload.len();
                endpoint
                    .worker
                    .packet(packet.kind, packet.seq, data.slice(offset..))
                    .await
            }
            Ok(_) => Err(anyhow::anyhow!("Неверный тип сообщения")),
            Err(error) => Err(error),
        };
        let status = endpoint.worker.status();
        ack(socket, status, result.err().map(|err| err.to_string())).await?;
        if last_status.elapsed() >= Duration::from_millis(85) {
            send_json(socket, Kind::Status, status.last_seq, &status).await?;
            last_status = std::time::Instant::now();
        }
    }
}

fn identify(endpoint: &Endpoint, bytes: &[u8]) -> Result<()> {
    let packet = Packet::decode(bytes)?;
    ensure!(
        packet.seq == 0 && packet.payload.len() <= 2048,
        "Неверное начало сессии"
    );
    let mut previous = endpoint.device.lock().unwrap();
    match packet.kind {
        Kind::Hello => {
            let hello: Hello = serde_json::from_slice(packet.payload)?;
            hello.validate()?;
            ensure!(
                previous.is_none(),
                "Сессия уже принадлежит телефону. Используйте resume"
            );
            *previous = Some(hello);
        }
        Kind::Resume => {
            let resume: Resume = serde_json::from_slice(packet.payload)?;
            ensure!(
                protocol::valid_device_id(&resume.device_id)
                    && previous
                        .as_ref()
                        .is_some_and(|device| device.device_id == resume.device_id),
                "Другой телефон"
            );
            ensure!(
                resume.last_seq <= endpoint.worker.status().last_seq,
                "Получатель ещё не подтвердил этот номер"
            );
        }
        _ => anyhow::bail!("Сначала отправьте hello или resume"),
    }
    Ok(())
}

async fn receive(socket: &mut WebSocket, limit: Duration) -> Result<axum::body::Bytes> {
    tokio::time::timeout(limit, async {
        while let Some(message) = socket.recv().await {
            match message? {
                Message::Binary(bytes) => return Ok(bytes),
                Message::Close(_) | Message::Text(_) => break,
                Message::Ping(_) | Message::Pong(_) => {}
            }
        }
        anyhow::bail!("Связь прервана")
    })
    .await
    .context("Тайм-аут связи")?
}

async fn ack(socket: &mut WebSocket, status: Status, message: Option<String>) -> Result<()> {
    let ack = Ack {
        last_seq: status.last_seq,
        next_seq: status.last_seq.saturating_add(1),
        message,
    };
    send_json(socket, Kind::Ack, status.last_seq, &ack).await
}

async fn send_json(
    socket: &mut WebSocket,
    kind: Kind,
    seq: u64,
    value: &impl serde::Serialize,
) -> Result<()> {
    let bytes = Packet::encode(kind, seq, &serde_json::to_vec(value)?);
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Binary(bytes.into())),
    )
    .await??;
    Ok(())
}

#[cfg(test)]
pub(super) fn loopback(roi_mm: f32, memory_mib: usize) -> Result<Session> {
    Session::listen(
        Ipv4Addr::LOCALHOST,
        None,
        roi_mm,
        memory_mib,
        egui::Context::default(),
    )
}
