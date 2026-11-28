use anyhow::{bail, ensure, Context, Result};
use glam::{Vec2, Vec3};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

const LIMIT: u64 = 256 * 1024 * 1024;

pub fn preview(input: &Path, size: u32) -> Result<Vec<u8>> {
    let folder = tempfile::tempdir()?;
    let output = folder.path().join("preview.bgra");
    let mut child = crate::process::hidden(&std::env::current_exe()?)
        .arg("--thumbnail")
        .arg(std::path::absolute(input)?)
        .arg(&output)
        .arg(size.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(18);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Миниатюра недоступна");
            let expected = u64::from(size) * u64::from(size) * 4;
            ensure!(
                output.metadata()?.len() == expected,
                "Неверный размер миниатюры"
            );
            return Ok(fs::read(output)?);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Превышено время подготовки миниатюры");
        }
        std::thread::sleep(Duration::from_millis(75));
    }
}

pub fn run(input: &Path, output: &Path, size: u32) -> Result<()> {
    let length = input.metadata()?.len();
    ensure!(
        (1..=LIMIT).contains(&length) && (16..=384).contains(&size),
        "Недопустимый размер миниатюры"
    );
    let mut project = crate::commands::Project::default();
    let extension = crate::import::extension(input);
    let mut source = input.to_owned();
    if extension == "bin" && input.file_name().is_some_and(|name| name == "model.bin") {
        source.set_extension(detect(input, length)?);
        fs::rename(input, &source)?;
    }
    match crate::import::extension(&source).as_str() {
        "thod3d" => project = crate::project_file::load(&source)?,
        "blend" => return fs::write(output, embedded_blend(&source, size)?).map_err(Into::into),
        ext if crate::import::NATIVE_FORMATS.contains(&ext) => {
            crate::import::import(&mut project, &source, 1.)?;
        }
        _ => bail!("Формат миниатюры не поддерживается"),
    }
    fs::write(output, render(&project, size)?)?;
    Ok(())
}

fn detect(path: &Path, length: u64) -> Result<&'static str> {
    let mut prefix = Vec::new();
    File::open(path)?.take(32 * 1024).read_to_end(&mut prefix)?;
    for (signature, format) in [
        (&b"glTF"[..], "glb"),
        (b"PXR-USDC", "usdc"),
        (b"#usda", "usda"),
        (b"Kaydara FBX Binary", "fbx"),
        (b"ply\n", "ply"),
        (b"ply\r\n", "ply"),
        (b"BLENDER", "blend"),
    ] {
        if prefix.starts_with(signature) {
            return Ok(format);
        }
    }
    if prefix.starts_with(b"PK\x03\x04") {
        let zip = zip::ZipArchive::new(File::open(path)?)?;
        let mut xml = false;
        let mut usd = false;
        for name in zip.file_names().map(str::to_ascii_lowercase) {
            if name.starts_with("3d/") && name.ends_with(".model") {
                return Ok("3mf");
            }
            xml |= name.ends_with(".xml");
            usd |= [".usd", ".usda", ".usdc"]
                .iter()
                .any(|suffix| name.ends_with(suffix));
        }
        if usd {
            return Ok("usdz");
        }
        if xml {
            return Ok("esx");
        }
    }
    if let Some(bytes) = prefix.get(80..84) {
        let triangles = u32::from_le_bytes(bytes.try_into()?);
        if triangles > 0 && 84 + 50 * u64::from(triangles) == length {
            return Ok("stl");
        }
    }
    let contents = String::from_utf8_lossy(&prefix);
    let contents = contents.trim_start_matches('\u{feff}').trim_start();
    if contents.starts_with('{') {
        if contents.contains("\"asset\"") {
            return Ok("gltf");
        }
        if contents.contains("\"parts\"") || contents.contains("\"project\"") {
            return Ok("thod3d");
        }
    }
    if contents.starts_with("solid") {
        return Ok("stl");
    }
    if contents.contains("FBXHeaderExtension:") {
        return Ok("fbx");
    }
    if contents
        .lines()
        .any(|line| line.starts_with("v ") || line.starts_with("v\t"))
    {
        return Ok("obj");
    }
    bail!("Не удалось определить формат миниатюры")
}

fn render(project: &crate::commands::Project, size: u32) -> Result<Vec<u8>> {
    let parts = project
        .parts
        .iter()
        .filter(|part| project.is_visible(part) && !part.mesh.tris.is_empty())
        .collect::<Vec<_>>();
    ensure!(!parts.is_empty(), "Нет видимой геометрии");
    let eye = Vec3::new(0.85, -1., 0.34).normalize();
    let right = Vec3::Z.cross(eye).normalize();
    let up = eye.cross(right);
    let projected = |point: Vec3| Vec3::new(right.dot(point), -up.dot(point), eye.dot(point));
    let mut low = Vec2::splat(f32::INFINITY);
    let mut high = Vec2::splat(f32::NEG_INFINITY);
    for part in &parts {
        let offset = Vec3::from_array(part.pos);
        for point in part.mesh.tris.iter().flatten() {
            let p = projected(Vec3::from_array(*point) + offset).truncate();
            low = low.min(p);
            high = high.max(p);
        }
    }
    let span = (high - low).max_element();
    ensure!(span.is_finite() && span > 0., "Пустая проекция");
    // Render at double size to smooth the silhouette in Explorer.
    let side = size as usize * 2;
    let scale = side as f32 * 0.86 / span;
    let center = Vec2::splat(side as f32 * 0.5) - (low + high) * (0.5 * scale);
    let mut depth = vec![f32::NEG_INFINITY; side * side];
    let mut pixels = vec![[0_u8; 4]; side * side];
    let light = (eye + up * 0.9 - right * 0.45).normalize();
    for part in parts {
        let offset = Vec3::from_array(part.pos);
        let texture = part.render_texture();
        let face_colors = part.render_face_colors();
        let color = part.color.unwrap_or([121, 161, 218]);
        for (index, tri) in part.mesh.tris.iter().enumerate() {
            let vertices = tri.map(|p| Vec3::from_array(p));
            let p = vertices.map(|v| projected(v + offset));
            let points = p.map(|v| v.truncate() * scale + center);
            let [a, b, c] = points;
            let area = (b - a).perp_dot(c - a);
            if !area.is_finite() || area.abs() < 0.0001 {
                continue;
            }
            let lightness = (vertices[1] - vertices[0])
                .cross(vertices[2] - vertices[0])
                .normalize_or_zero()
                .dot(light)
                .abs()
                * 0.53
                + 0.47;
            let from = a.min(b).min(c).floor().max(Vec2::ZERO).as_uvec2();
            let to = a
                .max(b)
                .max(c)
                .ceil()
                .min(Vec2::splat((side - 1) as f32))
                .as_uvec2();
            for y in from.y..=to.y {
                for x in from.x..=to.x {
                    let pos = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a;
                    let v = pos.perp_dot(c - a) / area;
                    let w = (b - a).perp_dot(pos) / area;
                    let u = 1. - v - w;
                    if u < 0. || v < 0. || w < 0. {
                        continue;
                    }
                    let z = u * p[0].z + v * p[1].z + w * p[2].z;
                    let pixel = y as usize * side + x as usize;
                    if z <= depth[pixel] {
                        continue;
                    }
                    let rgb = if let Some(texture) = texture {
                        let uv = texture.faces[index];
                        let coord = |axis| u * uv[0][axis] + v * uv[1][axis] + w * uv[2][axis];
                        let image = &texture.image;
                        let tx = (coord(0).clamp(0., 1.) * (image.width - 1) as f32) as usize;
                        let ty = (coord(1).clamp(0., 1.) * (image.height - 1) as f32) as usize;
                        let start = (ty * image.width as usize + tx) * 4;
                        let rgba = &image.rgba[start..start + 4];
                        if rgba[3] < 32 {
                            continue;
                        }
                        [rgba[0], rgba[1], rgba[2]]
                    } else if let Some(faces) = face_colors {
                        std::array::from_fn(|channel| {
                            (u * f32::from(faces[index][0][channel])
                                + v * f32::from(faces[index][1][channel])
                                + w * f32::from(faces[index][2][channel]))
                                as u8
                        })
                    } else {
                        color
                    };
                    pixels[pixel] = [rgb[2], rgb[1], rgb[0], 255];
                    for channel in &mut pixels[pixel][..3] {
                        *channel = (f32::from(*channel) * lightness) as u8;
                    }
                    depth[pixel] = z;
                }
            }
        }
    }
    let mut output = Vec::with_capacity(size as usize * size as usize * 4);
    for y in (0..side).step_by(2) {
        for x in (0..side).step_by(2) {
            let i = y * side + x;
            for channel in 0..4 {
                let sum: u16 = [i, i + 1, i + side, i + side + 1]
                    .iter()
                    .map(|&index| u16::from(pixels[index][channel]))
                    .sum();
                output.push((sum / 4) as u8);
            }
        }
    }
    ensure!(
        output.chunks_exact(4).any(|pixel| pixel[3] > 0),
        "Миниатюра пуста"
    );
    Ok(output)
}

fn embedded_blend(path: &Path, size: u32) -> Result<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(path)?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    ensure!(
        header.starts_with(b"BLENDER") && header[8] == b'v',
        "Нет совместимой встроенной миниатюры Blender"
    );
    let block_size = match header[7] {
        b'-' => 24,
        b'_' => 20,
        _ => bail!("Неизвестный заголовок Blender"),
    };
    let mut block = [0; 24];
    let mut previous = 0;
    while previous < 4 * 1024 * 1024 {
        file.read_exact(&mut block[..block_size])?;
        let length = u32::from_le_bytes(block[4..8].try_into()?);
        if &block[..4] == b"TEST" {
            let mut dimensions = [0; 8];
            file.read_exact(&mut dimensions)?;
            let w = u32::from_le_bytes(dimensions[..4].try_into()?);
            let h = u32::from_le_bytes(dimensions[4..].try_into()?);
            ensure!(
                (1..=1024).contains(&w) && (1..=1024).contains(&h) && w * h * 4 + 8 == length,
                "Некорректная миниатюра Blender"
            );
            let mut rgba = vec![0; (w * h * 4) as usize];
            file.read_exact(&mut rgba)?;
            let mut image =
                image::RgbaImage::from_raw(w, h, rgba).context("Некорректная миниатюра Blender")?;
            image::imageops::flip_vertical_in_place(&mut image);
            let preview = image::DynamicImage::ImageRgba8(image)
                .thumbnail(size, size)
                .to_rgba8();
            let mut result = image::RgbaImage::new(size, size);
            image::imageops::replace(
                &mut result,
                &preview,
                ((size - preview.width()) / 2).into(),
                ((size - preview.height()) / 2).into(),
            );
            let mut bytes = result.into_raw();
            for p in bytes.chunks_exact_mut(4) {
                p.swap(0, 2);
                for channel in 0..3 {
                    p[channel] = (u16::from(p[channel]) * u16::from(p[3]) / 255) as u8;
                }
            }
            return Ok(bytes);
        }
        if &block[..4] == b"ENDB" {
            break;
        }
        previous = file.seek(SeekFrom::Current(i64::from(length)))?;
    }
    bail!("В проекте Blender нет встроенной миниатюры")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an animated USDZ fixture"]
    fn shell_stream_without_filename_produces_an_alpha_thumbnail() -> Result<()> {
        let source = std::env::var_os("THOD3D_TEST_USDZ").context("Missing USDZ fixture")?;
        let folder = tempfile::tempdir()?;
        let model = folder.path().join("model.bin");
        fs::copy(source, &model)?;
        let output = folder.path().join("preview.bgra");
        run(&model, &output, 128)?;
        let bytes = fs::read(output)?;
        assert_eq!(bytes.len(), 128 * 128 * 4);
        assert!(bytes.chunks_exact(4).any(|p| p[3] == 0));
        assert!(bytes.chunks_exact(4).filter(|p| p[3] >= 244).count() > 350);
        Ok(())
    }
}
