use super::transport::{self, Tls, Transport};
use anyhow::{bail, ensure, Context, Result};
use axum::{
    body::{to_bytes, Bytes},
    extract::{Request, State as AxumState},
    http::{header, HeaderMap, HeaderValue, Method},
    response::Response,
    Router,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Seek, SeekFrom, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::Semaphore;

const MAX_FRAME: usize = 16 * 1024 * 1024;
const MAX_FRAMES: usize = 600;
const MAX_BYTES: u64 = 3 * 1024 * 1024 * 1024;
pub(super) const MIN_PHOTOS: usize = 6;
const MAX_VIDEO: u64 = 512 * 1024 * 1024;
const MAX_CHUNK: usize = 2 * 1024 * 1024;

#[derive(Serialize, Clone, Copy)]
pub(super) struct Video {
    pub bytes: u64,
    total: u64,
    pub complete: bool,
}

#[derive(Serialize, Clone)]
pub(super) struct Photo {
    pub id: String,
    pub bytes: usize,
    pub digest: String,
    pub mime: &'static str,
}

#[derive(Clone, Default, Serialize)]
pub(super) struct State {
    pub device: String,
    pub mode: String,
    pub photos: BTreeMap<String, Photo>,
    pub videos: BTreeMap<String, Video>,
    pub bytes: u64,
    pub finished: bool,
    revision: u64,
    pub pending: usize,
    secure_url: Option<String>,
}

impl State {
    pub fn ready(&self) -> bool {
        self.photos.len() >= MIN_PHOTOS || self.videos.values().any(|clip| clip.complete)
    }

    fn finish(&mut self) {
        if !self.finished {
            self.finished = true;
            self.revision += 1;
        }
    }
}

pub(super) struct Session {
    address: String,
    secure_address: Option<String>,
    folder: PathBuf,
    state: Arc<Mutex<State>>,
    prefix: String,
    ip: Ipv4Addr,
    transport: Transport,
    permits: Arc<Semaphore>,
}

struct HttpState {
    prefix: String,
    photos: PathBuf,
    videos: PathBuf,
    shared: Arc<Mutex<State>>,
    permits: Arc<Semaphore>,
    ctx: eframe::egui::Context,
}

struct PendingPhoto(Arc<HttpState>);

impl PendingPhoto {
    fn begin(state: &Arc<HttpState>) -> Result<Self> {
        let mut photo_state = state.shared.lock().unwrap();
        ensure!(!photo_state.finished, "Съёмка завершена");
        photo_state.pending += 1;
        drop(photo_state);
        state.ctx.request_repaint();
        Ok(Self(state.clone()))
    }
}

impl Drop for PendingPhoto {
    fn drop(&mut self) {
        self.0.shared.lock().unwrap().pending -= 1;
        self.0.ctx.request_repaint();
    }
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

impl Session {
    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn browser_camera(&self) -> Option<&str> {
        self.secure_address.as_deref()
    }

    pub fn status(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn ready(&self) -> bool {
        self.state.lock().unwrap().ready()
    }

    pub fn received_new_scan(&self, previous: u64) -> bool {
        let state = self.state.lock().unwrap();
        state.finished && state.revision != previous
    }

    pub fn reconstruction_inputs(&self) -> (PathBuf, Vec<PathBuf>, Vec<PathBuf>, u64) {
        let state = self.state.lock().unwrap();
        let folder = self.folder.join("photos");
        let photos = state
            .photos
            .values()
            .map(|photo| photo_path(&folder, &photo.id, photo.mime))
            .collect();
        let videos = state
            .videos
            .iter()
            .filter(|(_, clip)| clip.complete)
            .map(|(id, _)| self.folder.join("videos").join(format!("{id}.video")))
            .collect();
        (self.folder.clone(), photos, videos, state.revision)
    }

    pub fn start(ip: Ipv4Addr, tls: Option<Tls>, ctx: eframe::egui::Context) -> Result<Self> {
        let token = transport::token()?;
        let folder = crate::project_file::data_dir()
            .join("scan")
            .join(&token[..20]);
        fs::create_dir_all(folder.join("photos"))?;
        fs::create_dir_all(folder.join("videos"))?;
        let listener = transport::listener(ip)?;
        let prefix = format!("/s/{token}/");
        let port = listener.local_addr()?.port();
        let mut session = Self {
            address: format!("http://{ip}:{port}{prefix}"),
            secure_address: None,
            folder,
            state: Arc::new(Mutex::new(State::default())),
            prefix,
            ip,
            transport: Transport::new()?,
            permits: Arc::new(Semaphore::new(4)),
        };
        session
            .transport
            .listen(listener, None, session.router(ctx.clone()))?;
        if let Some(tls) = tls {
            session.enable_tls(tls, ctx)?;
        }
        Ok(session)
    }

    pub fn enable_tls(&mut self, tls: Tls, ctx: eframe::egui::Context) -> Result<()> {
        if self.secure_address.is_some() {
            return Ok(());
        }
        ensure!(
            !tls.domain.is_empty()
                && tls
                    .domain
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c)),
            "Введите имя хоста, указанное в доверенном сертификате"
        );
        let listener = transport::listener(self.ip)?;
        let port = listener.local_addr()?.port();
        let address = format!("https://{}:{port}{}", tls.domain, self.prefix);
        self.transport
            .listen(listener, Some(tls), self.router(ctx))?;
        self.state.lock().unwrap().secure_url = Some(address.clone());
        self.secure_address = Some(address);
        Ok(())
    }

    fn router(&self, ctx: eframe::egui::Context) -> Router {
        Router::new()
            .fallback(route_photo)
            .with_state(Arc::new(HttpState {
                prefix: self.prefix.clone(),
                photos: self.folder.join("photos"),
                videos: self.folder.join("videos"),
                shared: self.state.clone(),
                permits: self.permits.clone(),
                ctx,
            }))
    }
}

async fn route_photo(AxumState(state): AxumState<Arc<HttpState>>, request: Request) -> Response {
    let Some(route) = request
        .uri()
        .path()
        .strip_prefix(&state.prefix)
        .map(str::to_owned)
    else {
        return message(404, "Сессия недоступна");
    };
    let Ok(permit) = state.permits.clone().try_acquire_owned() else {
        return message(503, "Сервер занят, повторите запрос");
    };
    let (parts, body) = request.into_parts();
    let mut pending = None;
    let upload = (parts.method == Method::POST)
        .then(|| route.split_once('/'))
        .flatten();
    let data = if let Some((kind @ ("frame" | "video"), id)) = upload {
        if !valid_id(id) {
            return message(422, "Недопустимый идентификатор загрузки");
        }
        let limit = if kind == "video" {
            MAX_CHUNK
        } else {
            MAX_FRAME
        };
        let Some(length) = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
        else {
            return message(422, "Неизвестный размер загрузки");
        };
        if !(1..=limit).contains(&length) {
            return message(422, "Недопустимый размер загрузки");
        }
        if kind == "frame" {
            match PendingPhoto::begin(&state) {
                Ok(photo) => pending = Some(photo),
                Err(error) => return message(422, &error.to_string()),
            }
        }
        match tokio::time::timeout(transport::REQUEST_TIMEOUT, to_bytes(body, length)).await {
            Ok(Ok(bytes)) if bytes.len() == length => bytes,
            _ => return message(422, "Загрузка передана не полностью"),
        }
    } else {
        Bytes::new()
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let response = respond(&parts.method, &route, &parts.headers, &data, &state);
        drop(pending);
        state.ctx.request_repaint();
        response
    })
    .await
    .unwrap_or_else(|_| message(500, "Не удалось обработать запрос"))
}

fn respond(
    method: &Method,
    route: &str,
    headers: &HeaderMap,
    data: &[u8],
    state: &HttpState,
) -> Response {
    let HttpState {
        photos: folder,
        videos,
        shared,
        ..
    } = state;
    match (method, route) {
        (&Method::GET, "") => payload(
            200,
            "text/html; charset=utf-8",
            include_bytes!("mobile.html").to_vec(),
        ),
        (&Method::GET, "app.js") => payload(
            200,
            "text/javascript; charset=utf-8",
            include_bytes!("mobile.js").to_vec(),
        ),
        (&Method::GET, "style.css") => payload(
            200,
            "text/css; charset=utf-8",
            include_bytes!("mobile.css").to_vec(),
        ),
        (&Method::GET, "status") => {
            let mut state = shared.lock().unwrap();
            if let Some(user_agent) = headers
                .get(header::USER_AGENT)
                .and_then(|header| header.to_str().ok())
            {
                state.device = user_agent.chars().take(180).collect();
            }
            json(200, &*state)
        }
        (&Method::POST, "finish") => {
            let mut state = shared.lock().unwrap();
            if !state.ready() {
                message(
                    422,
                    &format!("Добавьте видео или хотя бы {MIN_PHOTOS} разных фотографий"),
                )
            } else {
                state.finish();
                json(200, &*state)
            }
        }
        (&Method::POST, "resume") => {
            let mut state = shared.lock().unwrap();
            state.finished = false;
            json(200, &*state)
        }
        (&Method::POST, route) if route.starts_with("frame/") => {
            let id = &route[6..];
            match receive_photo(headers, data, folder, shared, id) {
                Ok(photo) => json(200, &photo),
                Err(error) => message(422, &format!("{error:#}")),
            }
        }
        (&Method::POST, route) if route.starts_with("video/") && valid_id(&route[6..]) => {
            match receive_video(headers, data, videos, shared, &route[6..]) {
                Ok(video) => json(200, &video),
                Err(error) => message(422, &format!("{error:#}")),
            }
        }
        (&Method::DELETE, route) if route.starts_with("video/") && valid_id(&route[6..]) => {
            let id = &route[6..];
            let mut state = shared.lock().unwrap();
            if state.videos.get(id).is_some_and(|video| !video.complete) {
                if let Err(error) = fs::remove_file(videos.join(format!("{id}.part"))) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        return message(500, "Не удалось удалить незавершённое видео");
                    }
                }
                state.videos.remove(id);
            }
            json(200, &*state)
        }
        (&Method::DELETE, route) if route.starts_with("frame/") && valid_id(&route[6..]) => {
            let id = &route[6..];
            let mut state = shared.lock().unwrap();
            if state.finished {
                message(409, "Сначала продолжите съёмку")
            } else if let Some(photo) = state.photos.get(id) {
                match fs::remove_file(photo_path(folder, id, photo.mime)) {
                    Ok(()) => {
                        let photo = state.photos.remove(id).unwrap();
                        state.bytes -= photo.bytes as u64;
                        json(200, &*state)
                    }
                    Err(e) => message(500, &format!("Не удалось удалить кадр: {e}")),
                }
            } else {
                json(200, &*state)
            }
        }
        (&Method::GET, route) if route.starts_with("frame/") && valid_id(&route[6..]) => {
            let state = shared.lock().unwrap();
            state
                .photos
                .get(&route[6..])
                .and_then(|p| {
                    fs::read(photo_path(folder, &p.id, p.mime))
                        .ok()
                        .map(|bytes| payload(200, p.mime, bytes))
                })
                .unwrap_or_else(|| message(404, "Кадр не найден"))
        }
        (&Method::GET, route) if route.starts_with("thumb/") && valid_id(&route[6..]) => {
            let photo = shared.lock().unwrap().photos.get(&route[6..]).cloned();
            photo
                .and_then(|photo| thumbnail(folder, &photo).ok())
                .map_or_else(
                    || message(404, "Миниатюра недоступна"),
                    |bytes| payload(200, "image/jpeg", bytes),
                )
        }
        _ => message(404, "Страница не найдена"),
    }
}

fn valid_id(id: &str) -> bool {
    (8..=48).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

fn photo_path(folder: &Path, id: &str, mime: &str) -> PathBuf {
    folder.join(format!(
        "{id}.{}",
        if mime == "image/jpeg" { "jpg" } else { "png" }
    ))
}

fn receive_video(
    headers: &HeaderMap,
    bytes: &[u8],
    folder: &Path,
    shared: &Mutex<State>,
    id: &str,
) -> Result<Video> {
    let length = bytes.len();
    ensure!(
        (1..=MAX_CHUNK).contains(&length),
        "Неверный размер блока видео"
    );
    let number = |name: &'static str| -> Result<u64> {
        let header = headers
            .get(name)
            .context("В запросе отсутствует размер или позиция блока видео")?;
        Ok(header.to_str()?.parse()?)
    };
    let offset = number("X-Video-Offset")?;
    let total = number("X-Video-Length")?;
    ensure!(
        (1..=MAX_VIDEO).contains(&total),
        "Размер видео должен быть до 512 МиБ"
    );
    ensure!(
        offset <= total && length as u64 <= total - offset,
        "Неверная позиция блока видео"
    );
    let mut state = shared.lock().unwrap();
    let mut video = state.videos.get(id).copied().unwrap_or(Video {
        bytes: 0,
        total,
        complete: false,
    });
    ensure!(video.total == total, "Размер видео изменился");
    if offset < video.bytes {
        ensure!(
            offset + length as u64 <= video.bytes,
            "Блок перекрывает конец видео"
        );
        return Ok(video);
    }
    ensure!(
        offset == video.bytes && !state.finished,
        "Съёмка завершена или пропущен блок видео"
    );
    ensure!(
        state.videos.contains_key(id) || state.videos.len() < 4,
        "Не более четырёх видео в сессии"
    );
    let partial = folder.join(format!("{id}.part"));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&partial)?;
    // A failed write or rename can be retried from the last acknowledged offset.
    file.set_len(offset)?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)?;
    drop(file);
    video.bytes += length as u64;
    if video.bytes == total {
        fs::rename(&partial, folder.join(format!("{id}.video")))?;
        video.complete = true;
        state.finish();
    }
    state.videos.insert(id.into(), video);
    Ok(video)
}

fn thumbnail(folder: &Path, photo: &Photo) -> Result<Vec<u8>> {
    let cache = folder
        .parent()
        .context("Нет папки сессии")?
        .join("thumbnails");
    let reduced = cache.join(format!("{}.jpg", photo.id));
    if let Ok(image) = fs::read(&reduced) {
        return Ok(image);
    }
    let mut reader = image::ImageReader::open(photo_path(folder, &photo.id, photo.mime))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.thumbnail(200, 160);
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 80).encode_image(&image)?;
    fs::create_dir_all(&cache)?;
    fs::write(reduced, &encoded)?;
    Ok(encoded)
}

fn receive_photo(
    headers: &HeaderMap,
    bytes: &[u8],
    folder: &Path,
    shared: &Mutex<State>,
    id: &str,
) -> Result<Photo> {
    ensure!(valid_id(id), "Недопустимый номер кадра");
    let length = bytes.len();
    ensure!(
        (20..=MAX_FRAME).contains(&length),
        "Размер кадра должен быть от 20 байт до 16 МиБ"
    );
    let header = |name: &'static str| headers.get(name).and_then(|value| value.to_str().ok());
    let expected = header("X-Photo-Sha256");
    let mode = header("X-Scan-Mode");
    {
        let format = image::guess_format(bytes).context("Кадр должен быть в JPEG или PNG")?;
        let mime = match format {
            image::ImageFormat::Jpeg => "image/jpeg",
            image::ImageFormat::Png => "image/png",
            _ => bail!("Поддерживаются фотографии JPEG и PNG"),
        };
        let image = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let (w, h) = image.into_dimensions()?;
        ensure!(
            w >= 128 && h >= 128 && w <= 12_000 && h <= 12_000,
            "Размеры кадра вне диапазона"
        );
        let digest = format!("{:x}", Sha256::digest(bytes));
        if let Some(expected) = expected {
            ensure!(expected == digest, "Контрольная сумма кадра не совпала");
        }
        let mut state = shared.lock().unwrap();
        ensure!(!state.finished, "Съёмка завершена");
        if let Some(photo) = state.photos.get(id) {
            ensure!(photo.digest == digest, "Номер кадра уже занят");
            return Ok(photo.clone());
        }
        if let Some(photo) = state.photos.values().find(|photo| photo.digest == digest) {
            return Ok(photo.clone());
        }
        ensure!(
            state.photos.len() < MAX_FRAMES && state.bytes + length as u64 <= MAX_BYTES,
            "Достигнут лимит фото сессии"
        );
        let path = photo_path(folder, id, mime);
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(bytes)?;
        temp.persist_noclobber(path)?;
        let photo = Photo {
            id: id.into(),
            digest,
            bytes: length,
            mime,
        };
        state.photos.insert(id.into(), photo.clone());
        state.bytes += length as u64;
        if let Some(mode) = mode {
            state.mode = mode.chars().take(48).collect();
        }
        Ok(photo)
    }
}

fn json(code: u16, value: &impl Serialize) -> Response {
    payload(
        code,
        "application/json; charset=utf-8",
        serde_json::to_vec(value).unwrap_or_default(),
    )
}

fn message(code: u16, text: &str) -> Response {
    json(code, &serde_json::json!({"message": text}))
}

fn payload(code: u16, kind: &'static str, bytes: Vec<u8>) -> Response {
    let mut reply = transport::response(code, kind, bytes);
    reply.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'self'; img-src 'self' blob:; media-src 'self' blob:; frame-ancestors 'none'",
    ));
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    #[test]
    fn mobile_session_discards_corrupt_and_duplicate_uploads() -> Result<()> {
        let session = Session::start(Ipv4Addr::LOCALHOST, None, eframe::egui::Context::default())?;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(
            &vec![128; 128 * 128 * 3],
            128,
            128,
            image::ExtendedColorType::Rgb8,
        )?;
        let digest = format!("{:x}", Sha256::digest(&png));
        let call = |id: &str, hash: &str| {
            ureq::post(format!("{}frame/{id}", session.address))
                .header("Content-Type", "image/png")
                .header("X-Photo-Sha256", hash)
                .send(png.as_slice())
        };
        assert!(call("bad-photo", "invalid").is_err());
        assert!(call("first-photo", &digest)?.status().is_success());
        assert!(call("retry-photo", &digest)?.status().is_success());
        let state = session.state.lock().unwrap();
        assert_eq!(state.photos.len(), 1);
        assert!(state.photos.contains_key("first-photo"));
        assert_eq!(state.bytes, png.len() as u64);
        assert!(session.folder.join("photos/first-photo.png").is_file());
        Ok(())
    }

    #[test]
    fn video_upload_retries_without_duplicating_bytes_and_starts_when_complete() -> Result<()> {
        let session = Session::start(Ipv4Addr::LOCALHOST, None, eframe::egui::Context::default())?;
        let route = format!("{}video/clip-0001", session.address);
        let send = |offset: &str, body: &[u8]| {
            ureq::post(&route)
                .header("X-Video-Offset", offset)
                .header("X-Video-Length", "6")
                .send(body)
        };
        assert!(ureq::post(format!("{}finish", session.address))
            .send_empty()
            .is_err());
        assert!(send("3", b"def").is_err());
        send("0", b"abc")?;
        send("0", b"abc")?;
        assert!(!session.state.lock().unwrap().finished);
        send("3", b"def")?;
        send("3", b"def")?;
        let state = session.state.lock().unwrap();
        assert!(state.finished && state.ready());
        assert_eq!(state.revision, 1);
        assert_eq!(
            fs::read(session.folder.join("videos/clip-0001.video"))?,
            b"abcdef"
        );
        assert!(!session.folder.join("videos/clip-0001.part").exists());
        Ok(())
    }
}
