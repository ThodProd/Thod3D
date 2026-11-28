//! Экспорт 3MF без внешних зависимостей: zip без сжатия (stored) + XML-модель в миллиметрах.
use crate::{commands::Units, model::Mesh};
use std::collections::HashMap;

use std::io::Write;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `parts`: (имя, сетка уже в мировых координатах).
pub fn write_3mf(
    parts: &[(String, Mesh, Option<[u8; 3]>)],
    path: &std::path::Path,
    units: Units,
) -> anyhow::Result<()> {
    anyhow::ensure!(!parts.is_empty(), "нечего экспортировать");
    let mut res = String::new();
    let mut build = String::new();
    let scale = f64::from(units.mm());
    let unit = match units {
        Units::Mm => "millimeter",
        Units::Cm => "centimeter",
        Units::Inch => "inch",
    };
    for (i, (name, m, color)) in parts.iter().enumerate() {
        let id = i + 1;
        let mut idx: HashMap<(i64, i64, i64), usize> = HashMap::new();
        let (mut vs, mut ts) = (String::new(), String::new());
        for t in &m.tris {
            let mut ix = [0usize; 3];
            for (k, p) in t.iter().enumerate() {
                let key = (
                    (p[0] * 10000.0).round() as i64,
                    (p[1] * 10000.0).round() as i64,
                    (p[2] * 10000.0).round() as i64,
                );
                let n = idx.len();
                ix[k] = *idx.entry(key).or_insert_with(|| {
                    vs.push_str(&format!(
                        "<vertex x=\"{}\" y=\"{}\" z=\"{}\"/>",
                        f64::from(p[0]) / scale,
                        f64::from(p[1]) / scale,
                        f64::from(p[2]) / scale
                    ));
                    n
                });
            }
            ts.push_str(&format!(
                "<triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>",
                ix[0], ix[1], ix[2]
            ));
        }
        let property = if let Some([r, g, b]) = color {
            let palette = id + parts.len();
            res.push_str(&format!("<basematerials id=\"{palette}\"><base name=\"Цвет\" displaycolor=\"#{r:02X}{g:02X}{b:02X}\"/></basematerials>"));
            format!(" pid=\"{palette}\" pindex=\"0\"")
        } else {
            String::new()
        };
        res.push_str(&format!(
            "<object id=\"{id}\" name=\"{}\" type=\"model\"{property}><mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh></object>",
            esc(name)
        ));
        build.push_str(&format!("<item objectid=\"{id}\"/>"));
    }
    let model = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><model unit=\"{unit}\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><metadata name=\"Application\">Thod3D</metadata><resources>{res}</resources><build>{build}</build></model>"
    );
    let ct = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>";
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path)?);
    for (filename, contents) in [
        ("[Content_Types].xml", ct),
        ("_rels/.rels", rels),
        ("3D/3dmodel.model", &model),
    ] {
        zip.start_file(
            filename,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )?;
        zip.write_all(contents.as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}
