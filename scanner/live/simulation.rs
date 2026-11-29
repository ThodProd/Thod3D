use super::{
    fusion::Fusion,
    mesh::{Chunk, STRIDE},
    protocol::{Ack, Control, Depth, Hello, Kind, Packet, Pose, Resume},
    session::{loopback, Session},
    worker::Phase,
};
use anyhow::{ensure, Result};
use glam::{Mat4, Vec2, Vec3};
use std::{
    io::Cursor,
    net::{Ipv4Addr, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};
use tungstenite::{connect, stream::MaybeTlsStream, Message, WebSocket};

const W: usize = 64;
const DEVICE: &str = "d2e15084715de27d474a306e64af55c09405f366";
type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

#[derive(Clone, Copy, Debug)]
enum Shape {
    Sphere,
    Cube,
    Torus,
}

impl Shape {
    fn sdf(self, p: Vec3) -> f32 {
        match self {
            Self::Sphere => p.length() - 0.061,
            Self::Cube => {
                let q = p.abs() - Vec3::splat(0.05);
                q.max(Vec3::ZERO).length() + q.max_element().min(0.)
            }
            Self::Torus => Vec2::new(Vec2::new(p.x, p.z).length() - 0.055, p.y).length() - 0.021,
        }
    }

    fn depth(self, origin: Vec3, ray: Vec3) -> f32 {
        let direction = ray.normalize();
        let mut t = 0.07;
        for _ in 0..80 {
            let error = self.sdf(origin + direction * t);
            if error <= 0.00005 {
                return t / ray.length();
            }
            t += error;
            if t > 0.5 {
                break;
            }
        }
        0.
    }
}

fn orbit(yaw: f32, pitch: f32, number: u64) -> Pose {
    let point = Vec3::new(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    ) * 0.205;
    let camera_to_world = Mat4::look_at_rh(point, Vec3::ZERO, Vec3::Y).inverse();
    Pose {
        camera_to_world,
        intrinsics: [75., 75., W as f32 / 2., W as f32 / 2.],
        width: W as u32,
        height: W as u32,
        timestamp_us: number * 100_000,
    }
}

fn sample(shape: Shape, pose: Pose, pose_seq: u64) -> Depth {
    let mut metres = Vec::with_capacity(W * W);
    for y in 0..W {
        for x in 0..W {
            metres.push(shape.depth(pose.origin(), pose.ray(x, y, W, W)));
        }
    }
    Depth {
        pose_seq,
        width: W,
        height: W,
        metres,
        confidence: Some(vec![2; W * W]),
    }
}

fn pose_payload(pose: Pose) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend(pose.timestamp_us.to_le_bytes());
    data.extend(pose.width.to_le_bytes());
    data.extend(pose.height.to_le_bytes());
    data.extend(pose.intrinsics.into_iter().flat_map(f32::to_le_bytes));
    data.extend(
        pose.camera_to_world
            .to_cols_array()
            .into_iter()
            .flat_map(f32::to_le_bytes),
    );
    data
}

fn depth_payload(depth: &Depth, float: bool) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    data.extend(depth.pose_seq.to_le_bytes());
    data.extend((depth.width as u16).to_le_bytes());
    data.extend((depth.height as u16).to_le_bytes());
    data.extend([if float { 2 } else { 1 }, 1, 0, 0]);
    let mut raw = Vec::new();
    for &depth in &depth.metres {
        if float {
            raw.extend(depth.to_le_bytes());
        } else {
            raw.extend(((depth * 1000.).round() as u16).to_le_bytes());
        }
    }
    raw.extend(depth.confidence.as_deref().unwrap());
    data.extend(zstd::stream::encode_all(Cursor::new(raw), 1)?);
    Ok(data)
}

fn anchor_payload(version: u32, remove: bool) -> Vec<u8> {
    let mut data = vec![7; 16];
    data.extend(version.to_le_bytes());
    data.extend((if remove { 0u32 } else { 3 }).to_le_bytes());
    data.extend((if remove { 0u32 } else { 1 }).to_le_bytes());
    data.extend(
        Mat4::IDENTITY
            .to_cols_array()
            .into_iter()
            .flat_map(f32::to_le_bytes),
    );
    if !remove {
        for p in [[0., 0., 0.], [0.02, 0., 0.], [0., 0.025, 0.]] {
            data.extend(p.into_iter().flat_map(f32::to_le_bytes));
        }
        for _ in 0..3 {
            data.extend([0., 0., 1.].into_iter().flat_map(f32::to_le_bytes));
        }
        data.extend([0, 1, 2].into_iter().flat_map(u32::to_le_bytes));
    }
    data
}

fn endpoint(session: &Session) -> String {
    format!("{}ws", session.address().replacen("http://", "ws://", 1))
}

fn socket(addr: &str) -> Result<Socket> {
    for _ in 0..20 {
        match connect(addr) {
            Ok((mut socket, _)) => {
                if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
                    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
                }
                return Ok(socket);
            }
            Err(tungstenite::Error::Http(response)) if response.status() == 409 => {
                std::thread::sleep(Duration::from_millis(25))
            }
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("Предыдущий сокет не отключился")
}

fn exchange(socket: &mut Socket, wired: Vec<u8>) -> Result<Ack> {
    socket.send(Message::Binary(wired.into()))?;
    loop {
        let Message::Binary(data) = socket.read()? else {
            continue;
        };
        let packet = Packet::decode(&data)?;
        if packet.kind == Kind::Ack {
            return Ok(serde_json::from_slice(packet.payload)?);
        }
    }
}

fn send(socket: &mut Socket, kind: Kind, seq: u64, data: &[u8]) -> Result<()> {
    let ack = exchange(socket, Packet::encode(kind, seq, data))?;
    ensure!(
        ack.message.is_none() && ack.last_seq == seq,
        "Ожидали ACK {seq}, получено {} ({:?})",
        ack.last_seq,
        ack.message
    );
    Ok(())
}

fn hello(socket: &mut Socket, device_id: &str) -> Result<Ack> {
    let data = serde_json::to_vec(&Hello {
        device_id: device_id.into(),
        device: "scan-sim".into(),
        platform: "simulator".into(),
        depth: true,
        camera: false,
        mesh: true,
    })?;
    exchange(socket, Packet::encode(Kind::Hello, 0, &data))
}

fn wait_for(check: impl Fn() -> bool) -> Result<()> {
    let start = Instant::now();
    while !check() {
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "Тайм-аут обновления симулятора"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

#[test]
fn scan_sim_reconnect_replay_and_mesh_deltas() -> Result<()> {
    let session = loopback(240., 48)?;
    let addr = endpoint(&session);
    let forged = addr.replace(
        session.address().split('/').nth(4).unwrap(),
        &"0".repeat(40),
    );
    assert!(
        matches!(connect(forged.as_str()), Err(tungstenite::Error::Http(rep)) if rep.status() == 404)
    );
    let mut client = socket(&addr)?;
    assert!(hello(&mut client, DEVICE)?.message.is_none());
    let missed = [2, 5, 8];
    for seq in 1..=10 {
        if missed.contains(&seq) {
            let gap = exchange(&mut client, Packet::encode(Kind::Heartbeat, seq + 1, &[]))?;
            assert!(gap.message.is_some());
            assert_eq!(gap.next_seq, seq);
        }
        send(&mut client, Kind::Heartbeat, seq, &[])?;
    }
    let mut corrupt = Packet::encode(Kind::Heartbeat, 11, &[]);
    corrupt[20] ^= 1;
    let rejected = exchange(&mut client, corrupt)?;
    assert_eq!(rejected.last_seq, 10);
    assert!(rejected.message.unwrap().contains("CRC32"));
    drop(client);

    let mut foreign = socket(&addr)?;
    assert!(hello(&mut foreign, &"e".repeat(40))?.message.is_some());
    drop(foreign);

    let mut client = socket(&addr)?;
    let data = serde_json::to_vec(&Resume {
        device_id: DEVICE.into(),
        last_seq: 9,
    })?;
    let ack = exchange(&mut client, Packet::encode(Kind::Resume, 0, &data))?;
    assert_eq!(ack.next_seq, 11);
    send(&mut client, Kind::Heartbeat, 10, &[])?;
    send(&mut client, Kind::MeshChunk, 11, &anchor_payload(2, false))?;
    wait_for(|| session.preview(true).status.anchor_mesh.triangles == 1)?;
    let previous = session.preview(true).buffers;
    send(&mut client, Kind::MeshChunk, 12, &anchor_payload(1, true))?;
    assert!(std::sync::Arc::ptr_eq(
        &previous[0].0,
        &session.preview(true).buffers[0].0
    ));
    send(&mut client, Kind::MeshChunk, 13, &anchor_payload(3, true))?;
    wait_for(|| session.preview(true).status.anchor_mesh.chunks == 0)?;

    send(
        &mut client,
        Kind::Pose,
        14,
        &pose_payload(orbit(0., 0.1, 14)),
    )?;
    send(
        &mut client,
        Kind::Depth,
        15,
        &depth_payload(&sample(Shape::Sphere, orbit(0., 0.1, 14), 14), false)?,
    )?;
    wait_for(|| session.preview(false).status.depth_mesh.triangles > 0)?;
    send(
        &mut client,
        Kind::Control,
        16,
        &serde_json::to_vec(&Control::Finish)?,
    )?;
    wait_for(|| session.preview(false).status.phase == Phase::Finished)?;
    Ok(())
}

#[test]
fn scan_sim_known_surfaces_incrementally() {
    for shape in [Shape::Sphere, Shape::Cube, Shape::Torus] {
        let mut fusion = Fusion::new(240., 48 * 1024 * 1024);
        let mut mesh = std::collections::HashMap::new();
        let mut increased = false;
        for number in 0..24 {
            let yaw = number as f32 * 2.399963;
            let y = (number as f32 + 0.5) / 12. - 1.;
            let pose = orbit(yaw, y.asin(), number);
            let depth = sample(shape, pose, number);
            assert!(fusion.observe(pose, &depth, None) > 0);
            let before = mesh.len();
            for (id, chunk) in fusion.updates(usize::MAX) {
                if let Some(chunk) = chunk {
                    mesh.insert(id, chunk);
                } else {
                    mesh.remove(&id);
                }
            }
            if before > 0 && mesh.len() > before {
                increased = true;
            }
        }
        assert!(increased, "{shape:?}: mesh should grow by chunks");
        assert!(mesh.len() > 10, "{shape:?}: mesh is missing");
        assert!(fusion.updates(usize::MAX).is_empty());
        let errors = mesh
            .values()
            .flat_map(|chunk: &Chunk| {
                let (vertices, _) = chunk.buffers();
                vertices
                    .chunks_exact(STRIDE)
                    .map(|v| {
                        let world = Vec3::new(v[0], v[2], -v[1]) * 0.001;
                        shape.sdf(world).abs() * 1000.
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let max = errors.iter().copied().fold(0.0f32, f32::max);
        println!(
            "{shape:?}: {} chunks, {} vertices, maximum error {max:.2} mm",
            mesh.len(),
            errors.len()
        );
        assert!(max <= 2. * fusion.voxel_mm(), "{shape:?}: error {max} mm");
        let coverage = fusion.coverage();
        assert!(coverage.sectors[0] && coverage.sectors[25]);
        assert!(coverage.seen_twice > 0);
    }
}

#[test]
fn fusion_bounds_memory() {
    let mut fusion = Fusion::new(240., 12 * 1024);
    let pose = orbit(0., 0., 1);
    fusion.observe(pose, &sample(Shape::Cube, pose, 1), None);
    assert!(fusion.memory_limited());
    assert!(fusion.updates(usize::MAX).len() <= 2);
}

#[test]
fn live_websocket_accepts_the_local_ca_and_checks_origin() -> Result<()> {
    let (tls, root) = crate::scanner::camera_tls::LocalCertificate::loopback()?;
    let fingerprint = tls.fingerprint()?;
    let session = Session::start(
        Ipv4Addr::LOCALHOST,
        tls,
        240.,
        48,
        eframe::egui::Context::default(),
    )?;
    let authority = session.address().split('/').nth(2).unwrap();
    let uri = format!("{}ws", session.address().replacen("https://", "wss://", 1));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(rustls::pki_types::CertificateDer::from(root.clone()))?;
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let config = Arc::new(config);
    let mut request = tungstenite::client::IntoClientRequest::into_client_request(uri.as_str())?;
    request.headers_mut().insert(
        tungstenite::http::header::ORIGIN,
        "https://example.com".parse()?,
    );
    assert!(matches!(
        tungstenite::client_tls_with_config(
            request,
            TcpStream::connect(authority)?,
            None,
            Some(tungstenite::Connector::Rustls(config.clone()))
        ),
        Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response))) if response.status() == 403
    ));
    let stream = TcpStream::connect(authority)?;
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    let (mut ws, _) = tungstenite::client_tls_with_config(
        uri,
        stream,
        None,
        Some(tungstenite::Connector::Rustls(config)),
    )
    .map_err(|err| anyhow::anyhow!("{err}"))?;
    assert!(hello(&mut ws, DEVICE)?.message.is_none());
    send(&mut ws, Kind::Heartbeat, 1, &[])?;

    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let ca = RootCerts::new_with_certs(&[Certificate::from_der(&root).to_owned()]);
    let client: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().root_certs(ca).build())
        .build()
        .into();
    let mut page = client.get(session.address()).call()?;
    let csp = page
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()?;
    assert!(csp.contains(&format!("wss://{authority}")));
    assert!(page.body_mut().read_to_string()?.contains(&fingerprint));
    Ok(())
}
