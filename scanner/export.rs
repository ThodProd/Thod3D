use crate::model::{Part, TextureImage};
use anyhow::{bail, ensure, Context, Result};
use image::{codecs::png::PngEncoder, ImageEncoder};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

pub const FORMATS: &[(&str, &str)] = &[
    ("glb", "GLB"),
    ("gltf", "glTF"),
    ("obj", "OBJ + MTL"),
    ("ply", "PLY + PNG"),
    ("stl", "STL"),
];

pub fn save(part: &Part, source: &Path, output: &Path, extension: &str) -> Result<()> {
    let folder = output.parent().context("Нет папки экспорта")?;
    match extension {
        "ply" => {
            let image = folder.join("texture.png");
            ensure!(!image.exists(), "Выберите папку без texture.png");
            let original = source
                .parent()
                .context("Нет папки результата")?
                .join("texture.png");
            write_new(&image, &fs::read(original)?)?;
            fs::copy(source, output)?;
        }
        "stl" => part.mesh.write_stl(&part.name, output)?,
        "obj" => write_obj(part, output)?,
        "glb" | "gltf" => write_gltf(part, output, extension == "glb")?,
        _ => bail!("Неизвестный формат экспорта"),
    }
    Ok(())
}

fn png(image: &TextureImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes).write_image(
        &image.rgba,
        image.width,
        image.height,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(bytes)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("Нет папки для экспорта")?;
    let mut output = tempfile::NamedTempFile::new_in(folder)?;
    output.write_all(bytes)?;
    output.persist_noclobber(path)?;
    Ok(())
}

fn write_obj(part: &Part, output: &Path) -> Result<()> {
    let texture = part.render_texture();
    let folder = output.parent().context("Нет папки OBJ")?;
    let title = output
        .file_stem()
        .and_then(|name| name.to_str())
        .context("Имя OBJ не читается")?;
    let escaped = title.replace(['\r', '\n'], "_");
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    let mut file = BufWriter::new(staged.as_file_mut());
    if let Some(texture) = texture {
        let material = format!("{escaped}.mtl");
        let image = format!("{escaped}-texture.png");
        ensure!(
            !folder.join(&material).exists() && !folder.join(&image).exists(),
            "Файлы материала с этим именем уже существуют"
        );
        write_new(&folder.join(&image), &png(&texture.image)?)?;
        write_new(
            &folder.join(&material),
            format!("newmtl scan\nKd 1 1 1\nmap_Kd {image}\n").as_bytes(),
        )?;
        writeln!(file, "mtllib {material}\nusemtl scan")?;
    }
    for (index, face) in part.mesh.tris.iter().enumerate() {
        for point in face {
            writeln!(file, "v {} {} {}", point[0], point[1], point[2])?;
        }
        if let Some(texture) = texture {
            for [u, v] in texture.faces[index] {
                writeln!(file, "vt {u} {}", 1. - v)?;
            }
        }
    }
    for index in 0..part.mesh.tris.len() {
        let [a, b, c] = [index * 3 + 1, index * 3 + 2, index * 3 + 3];
        if texture.is_some() {
            writeln!(file, "f {a}/{a} {b}/{b} {c}/{c}")?;
        } else {
            writeln!(file, "f {a} {b} {c}")?;
        }
    }
    file.flush()?;
    drop(file);
    staged.persist(output)?;
    Ok(())
}

fn write_gltf(part: &Part, path: &Path, packed: bool) -> Result<()> {
    let texture = part.render_texture();
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    let count = part.mesh.tris.len() * 3;
    let mut data = Vec::with_capacity(count * 12);
    for [x, y, z] in part.mesh.tris.iter().flatten().copied() {
        let xyz = [x / 1000., z / 1000., -y / 1000.];
        for (axis, v) in xyz.into_iter().enumerate() {
            low[axis] = low[axis].min(v);
            high[axis] = high[axis].max(v);
            data.extend(v.to_le_bytes());
        }
    }
    let mut views = vec![json!({"buffer":0,"byteOffset":0,"byteLength":data.len(),"target":34962})];
    let mut accessors = vec![
        json!({"bufferView":0,"componentType":5126,"count":count,"type":"VEC3","min":low,"max":high}),
    ];
    let mut primitive = json!({"attributes":{"POSITION":0}, "mode":4});
    let mut materials = Value::Null;
    let mut image_data = Value::Null;
    if let Some(map) = texture {
        let uv_offset = data.len();
        for value in map.faces.iter().flatten().flatten() {
            data.extend(value.to_le_bytes());
        }
        views.push(json!({"buffer":0,"byteOffset":uv_offset,"byteLength":data.len()-uv_offset,"target":34962}));
        accessors.push(json!({"bufferView":1,"componentType":5126,"count":count,"type":"VEC2"}));
        primitive["attributes"]["TEXCOORD_0"] = 1.into();
        primitive["material"] = 0.into();
        materials = json!([{"pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0,"roughnessFactor":1}}]);
        let start = data.len();
        data.extend(png(&map.image)?);
        views.push(json!({"buffer":0,"byteOffset":start,"byteLength":data.len()-start}));
        image_data = json!([{"bufferView":2,"mimeType":"image/png"}]);
    }
    let mut description = json!({
        "asset":{"version":"2.0","generator":"Thod3D"},
        "scene":0, "scenes":[{"nodes":[0]}], "nodes":[{"mesh":0,"name":part.name}],
        "meshes":[{"primitives":[primitive]}], "buffers":[{"byteLength":data.len()}],
        "bufferViews":views, "accessors":accessors
    });
    if texture.is_some() {
        description["materials"] = materials;
        description["images"] = image_data;
        description["textures"] = json!([{"source":0}]);
    }
    if !packed {
        let buffer = path.with_extension("bin");
        description["buffers"][0]["uri"] = buffer
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| urlencoding::encode(name).into_owned())
            .context("Имя буфера не читается")?
            .into();
        write_new(&buffer, &data)?;
        fs::write(path, serde_json::to_vec_pretty(&description)?)?;
        return Ok(());
    }
    let mut json = serde_json::to_vec(&description)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let size = u32::try_from(28 + json.len() + data.len())?;
    let mut output = BufWriter::new(fs::File::create(path)?);
    output.write_all(b"glTF")?;
    output.write_all(&2u32.to_le_bytes())?;
    output.write_all(&size.to_le_bytes())?;
    output.write_all(&(json.len() as u32).to_le_bytes())?;
    output.write_all(b"JSON")?;
    output.write_all(&json)?;
    output.write_all(&(data.len() as u32).to_le_bytes())?;
    output.write_all(b"BIN\0")?;
    output.write_all(&data)?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::Project,
        model::{Kind, Mesh, TextureMap},
    };
    use std::sync::Arc;

    #[test]
    fn scan_export_roundtrips_texture_in_glb_and_gltf() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let mut project = Project::default();
        let id = project.add("Scan", Kind::Imported, [0.; 3]);
        let part = project.get(id)?;
        part.mesh = Arc::new(Mesh {
            tris: vec![[[0., 0., 0.], [125., 0., 0.], [0., 250., 0.]]],
        });
        let face = [[0., 0.], [1., 0.], [0., 1.]];
        part.texture = Some(Arc::new(TextureMap {
            image: Arc::new(TextureImage {
                width: 1,
                height: 1,
                rgba: vec![12, 34, 56, 255],
            }),
            faces: vec![face],
        }));
        for extension in ["glb", "gltf"] {
            let path = folder.path().join(format!("Test scan.{extension}"));
            save(part, &path, &path, extension)?;
            let mut reopened = Project::default();
            crate::import::import(&mut reopened, &path, 1.)?;
            assert_eq!(reopened.parts[0].mesh.tris, part.mesh.tris);
            let texture = reopened.parts[0]
                .render_texture()
                .context("Текстура потерялась")?;
            assert_eq!(texture.faces, vec![face]);
            assert_eq!(texture.image.rgba, vec![12, 34, 56, 255]);
        }
        Ok(())
    }
}
