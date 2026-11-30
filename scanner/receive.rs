use super::{camera_tls::LocalCertificate, transport};
use crate::commands::Project;
use anyhow::{bail, Context, Result};
use axum::{
    body::{Body, HttpBody},
    extract::State,
    http::header,
    response::Response,
    routing::post,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    fs,
    future::poll_fn,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{mpsc, Arc},
};
use tokio::{io::AsyncWriteExt, sync::Semaphore};

const MAX_MODEL: usize = 256 * 1024 * 1024;

pub(super) struct Model {
    folder: tempfile::TempDir,
    filename: String,
    pub preview: Project,
}

impl Model {
    pub fn name(&self) -> &str {
        &self.filename
    }

    pub fn keep(self) -> PathBuf {
        self.folder.keep().join(self.filename)
    }
}

pub(super) struct Session {
    _transport: transport::Transport,
    link: String,
    incoming: mpsc::Receiver<Model>,
}

struct Inbox {
    folder: PathBuf,
    permit: Semaphore,
    send: mpsc::Sender<Model>,
    ctx: eframe::egui::Context,
}

impl Session {
    pub fn start(ip: Ipv4Addr, ctx: eframe::egui::Context) -> Result<Self> {
        let folder = crate::project_file::data_dir()
            .join("scan")
            .join("received");
        fs::create_dir_all(&folder)?;
        Self::listen(ip, LocalCertificate::prepare(ip)?.tls(), folder, ctx)
    }

    fn listen(
        ip: Ipv4Addr,
        tls: transport::Tls,
        folder: PathBuf,
        ctx: eframe::egui::Context,
    ) -> Result<Self> {
        let fingerprint = tls.fingerprint()?;
        let listener = transport::listener(ip)?;
        let port = listener.local_addr()?.port();
        let token = transport::token()?;
        let link = format!("thodscan://send?host={ip}&port={port}&token={token}&fp={fingerprint}");
        let (send, incoming) = mpsc::channel();
        let router = Router::new()
            .route(&format!("/s/{token}/model"), post(upload))
            .with_state(Arc::new(Inbox {
                folder,
                permit: Semaphore::new(1),
                send,
                ctx,
            }));
        let transport = transport::Transport::new()?;
        transport.listen(listener, tls, router)?;
        Ok(Self {
            _transport: transport,
            link,
            incoming,
        })
    }

    pub fn link(&self) -> &str {
        &self.link
    }

    pub fn take(&self) -> Option<Model> {
        self.incoming.try_recv().ok()
    }
}

async fn upload(State(inbox): State<Arc<Inbox>>, request: axum::extract::Request) -> Response {
    let Ok(permit) = inbox.permit.try_acquire() else {
        return message(
            409,
            "Редактор уже принимает модель или показывает полученный файл",
        );
    };
    let Ok(filename) = filename(request.headers()) else {
        return message(422, "Выберите файл GLB, STL, OBJ или PLY");
    };
    if request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|length| length > MAX_MODEL)
    {
        return message(413, "Файл превышает 256 МиБ");
    }
    let folder = match tokio::time::timeout(
        transport::REQUEST_TIMEOUT,
        receive_file(&inbox.folder, &filename, request.into_body()),
    )
    .await
    {
        Ok(Ok(folder)) => folder,
        _ => return message(422, "Файл не получен полностью или превышает 256 МиБ"),
    };
    match tokio::task::spawn_blocking(move || preview(folder, filename)).await {
        Ok(Ok(model)) => {
            if inbox.send.send(model).is_err() {
                return message(410, "Редактор закрыл приём моделей");
            }
            permit.forget();
            inbox.ctx.request_repaint();
            message(
                200,
                "Модель получена. Нажмите «Добавить на сцену» в Thod3D.",
            )
        }
        Ok(Err(error)) => message(422, &format!("Не удалось открыть модель: {error:#}")),
        _ => message(500, "Не удалось принять модель"),
    }
}

fn filename(headers: &axum::http::HeaderMap) -> Result<String> {
    let encoded = headers
        .get("x-model-name")
        .context("Нет имени файла")?
        .as_bytes();
    if encoded.len() > 1024 {
        bail!("Слишком длинное имя");
    }
    let name = String::from_utf8(STANDARD.decode(encoded)?)?;
    let (stem, extension) = name.rsplit_once('.').context("Нет расширения")?;
    let extension = extension.to_ascii_lowercase();
    if !matches!(extension.as_str(), "glb" | "stl" | "obj" | "ply") {
        bail!("Недопустимый формат");
    }
    let stem: String = stem
        .chars()
        .take(80)
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = stem.trim();
    let stem = if stem.is_empty() {
        "Модель"
    } else {
        stem
    };
    let reserved = ["CON", "PRN", "AUX", "NUL"];
    let upper = stem.to_ascii_uppercase();
    let prefix = if reserved.contains(&upper.as_str())
        || (upper.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT")))
    {
        "_"
    } else {
        ""
    };
    Ok(format!("{prefix}{stem}.{extension}"))
}

async fn receive_file(folder: &Path, filename: &str, mut body: Body) -> Result<tempfile::TempDir> {
    let folder = tempfile::Builder::new()
        .prefix("model-")
        .tempdir_in(folder)?;
    let mut output = tokio::fs::File::create(folder.path().join(filename)).await?;
    let mut size = 0;
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let Ok(chunk) = frame?.into_data() else {
            continue;
        };
        size += chunk.len();
        anyhow::ensure!(size <= MAX_MODEL, "Файл превышает 256 МиБ");
        output.write_all(&chunk).await?;
    }
    anyhow::ensure!(size > 0, "Файл пуст");
    output.flush().await?;
    Ok(folder)
}

fn preview(folder: tempfile::TempDir, filename: String) -> Result<Model> {
    let path = folder.path().join(&filename);
    let mut preview = Project::default();
    crate::import::import(&mut preview, &path, 1.)?;
    preview.selection.clear();
    Ok(Model {
        folder,
        filename,
        preview,
    })
}

fn message(code: u16, text: &str) -> Response {
    transport::response(code, "text/plain; charset=utf-8", text.to_owned())
}
pub(super) fn addresses() -> Vec<Ipv4Addr> {
    let preferred = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .ok()
        .and_then(|socket| {
            socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
            match socket.local_addr().ok()?.ip() {
                std::net::IpAddr::V4(ip) => Some(ip),
                _ => None,
            }
        });
    let mut values = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(ip)
                if (ip.is_private() || ip.is_link_local()) && !ip.is_loopback() =>
            {
                Some(ip)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    values.sort_by_key(|ip| {
        (
            Some(*ip) != preferred,
            ip.is_link_local(),
            ip.octets()[0] != 192,
            *ip,
        )
    });
    values.dedup();
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::tls::{Certificate, RootCerts, TlsConfig};

    #[test]
    fn received_glb_keeps_the_embedded_texture() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let mut bin = Vec::new();
        let positions = [[0_f32, 0., 0.], [0.1, 0., 0.], [0., 0.1, 0.]];
        let uv = [[0.2_f32, 0.2], [0.8, 0.2], [0.2, 0.8]];
        for (position, uv) in positions.into_iter().zip(uv) {
            for value in position.into_iter().chain([0., 0., 1.]).chain(uv) {
                bin.extend_from_slice(&value.to_le_bytes());
            }
        }
        let image_offset = bin.len();
        let pixels = image::RgbImage::from_pixel(4, 4, image::Rgb([231, 136, 40]));
        let mut png = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut png, image::ImageFormat::Png)?;
        bin.extend(png.into_inner());
        let image_length = bin.len() - image_offset;
        let document = serde_json::json!({
            "asset": {"version": "2.0", "generator": "ThodScanner"},
            "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
            "meshes": [{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2},"material":0}]}],
            "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
            "textures":[{"source":0}], "images":[{"bufferView":1,"mimeType":"image/png"}],
            "buffers":[{"byteLength":bin.len()}],
            "bufferViews":[
                {"buffer":0,"byteOffset":0,"byteLength":image_offset,"byteStride":32,"target":34962},
                {"buffer":0,"byteOffset":image_offset,"byteLength":image_length}
            ],
            "accessors":[
                {"bufferView":0,"byteOffset":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[0.1,0.1,0]},
                {"bufferView":0,"byteOffset":12,"componentType":5126,"count":3,"type":"VEC3"},
                {"bufferView":0,"byteOffset":24,"componentType":5126,"count":3,"type":"VEC2"}
            ]
        });
        let mut json = serde_json::to_vec(&document)?;
        json.resize(json.len().next_multiple_of(4), b' ');
        bin.resize(bin.len().next_multiple_of(4), 0);
        let mut glb = Vec::new();
        for value in [
            0x46546C67,
            2,
            (28 + json.len() + bin.len()) as u32,
            json.len() as u32,
            0x4E4F534A,
        ] {
            glb.extend_from_slice(&value.to_le_bytes());
        }
        glb.extend_from_slice(&json);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942_u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-model-name", STANDARD.encode("Модель.glb").parse()?);
        let name = filename(&headers)?;
        fs::write(folder.path().join(&name), glb)?;
        let model = preview(folder, name)?;
        let part = &model.preview.parts[0];
        assert_eq!(part.mesh.tris.len(), 1);
        assert_eq!(
            part.render_texture()
                .context("Текстура GLB потеряна")?
                .image
                .width,
            4
        );
        Ok(())
    }

    #[test]
    fn receive_over_https_retries_invalid_files_and_keeps_only_the_accepted_model() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let ip = Ipv4Addr::LOCALHOST;
        let cert = LocalCertificate::prepare_at(ip, &folder.path().join("cert.json"))?;
        let roots = RootCerts::new_with_certs(&[Certificate::from_der(cert.root()).to_owned()]);
        let tls = TlsConfig::builder().root_certs(roots).build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .build()
            .into();
        let session = Session::listen(ip, cert.tls(), folder.path().into(), Default::default())?;
        let values: std::collections::HashMap<_, _> = session
            .link()
            .split_once('?')
            .unwrap()
            .1
            .split('&')
            .filter_map(|item| item.split_once('='))
            .collect();
        let url = format!(
            "https://{ip}:{}/s/{}/model",
            values["port"], values["token"]
        );

        let name = STANDARD.encode("Скан.stl");
        let bad = agent
            .post(&url)
            .header("X-Model-Name", &name)
            .send(b"invalid".as_slice())?;
        assert_eq!(bad.status(), 422);
        assert!(session.take().is_none());

        let stl = b"solid sample\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid sample\n";
        let good = agent
            .post(&url)
            .header("X-Model-Name", &name)
            .send(stl.as_slice())?;
        assert_eq!(good.status(), 200);
        let model = session.take().context("Нет модели для предпросмотра")?;
        assert_eq!(model.preview.parts[0].mesh.tris.len(), 1);
        let duplicate = agent
            .post(&url)
            .header("X-Model-Name", &name)
            .send(stl.as_slice())?;
        assert_eq!(duplicate.status(), 409);

        let kept = model.keep();
        drop(session);
        assert_eq!(fs::read(kept)?, stl);
        Ok(())
    }
}
