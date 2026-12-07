//! Export : SVG (vectoriel), PNG et JPG (rastérisés via resvg depuis le SVG).
use crate::doc::Document;
use crate::scene;
use crate::svg;
use crate::world::Data;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Svg,
    Png,
    Jpg,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Svg => "svg",
            Format::Png => "png",
            Format::Jpg => "jpg",
        }
    }
}

pub fn svg_string(doc: &Document, data: &Data) -> String {
    let prims = scene::build(doc, data);
    svg::to_svg(&prims, doc.page.w, doc.page.h, &doc.page.font)
}

/// `dpi` : 96 = taille de la page en pixels ; 300 = qualité impression.
pub fn render_rgba(svg_text: &str, doc: &Document, dpi: f32) -> Result<(u32, u32, Vec<u8>), String> {
    let mut opt = resvg::usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_str(svg_text, &opt).map_err(|e| e.to_string())?;
    let k = (dpi / 96.0).clamp(0.1, 8.0);
    let (w, h) = ((doc.page.w * k).round() as u32, (doc.page.h * k).round() as u32);
    if (w as u64) * (h as u64) > 120_000_000 {
        return Err("image trop grande (limite 120 Mpx)".into());
    }
    let mut pix = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("allocation de l'image impossible")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(k, k), &mut pix.as_mut());
    // dé-prémultiplier
    let mut data = pix.take();
    for px in data.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Ok((w, h, data))
}

pub fn export(doc: &Document, data: &Data, path: &Path, fmt: Format, dpi: f32, jpg_quality: u8) -> Result<(), String> {
    let svg_text = svg_string(doc, data);
    match fmt {
        Format::Svg => std::fs::write(path, svg_text).map_err(|e| e.to_string()),
        Format::Png => {
            let (w, h, data) = render_rgba(&svg_text, doc, dpi)?;
            image::save_buffer(path, &data, w, h, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())
        }
        Format::Jpg => {
            let (w, h, data) = render_rgba(&svg_text, doc, dpi)?;
            let rgb: Vec<u8> = data
                .chunks_exact(4)
                .flat_map(|p| {
                    let a = p[3] as u32;
                    // composition sur blanc
                    [0, 1, 2].map(|i| ((p[i] as u32 * a + 255 * (255 - a)) / 255) as u8)
                })
                .collect();
            let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), jpg_quality.clamp(1, 100));
            enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_parses_and_renders() {
        let world = Data::embedded_only();
        let mut d = Document::default();
        d.title.text = "Test <&> é".into();
        let svg = svg_string(&d, &world);
        assert!(svg.starts_with("<?xml"));
        let (w, h, data) = render_rgba(&svg, &d, 48.0).expect("render");
        assert_eq!(data.len(), (w * h * 4) as usize);
        assert!(data.chunks_exact(4).any(|p| p[3] == 255));
    }
}

#[cfg(test)]
mod manual {
    use super::*;
    use crate::doc::*;

    #[test]
    #[ignore]
    fn sample_png() {
        let out = std::env::var("ECARTE_OUT").expect("ECARTE_OUT");
        let data = Data::embedded_only();
        let mut d = Document::default();
        d.title.text = "Europe — test".into();
        d.map.zoom = 4.5;
        d.map.center_lon = 12.0;
        d.map.center_lat = 52.0;
        d.map.country_colors.insert("FRA".into(), [220, 120, 90, 255]);
        d.map.capitals.mode = crate::doc::CapMode::PointsAndNames;
        d.map.country_labels = true;
        d.legend.visible = true;
        d.legend.entries.push(([220, 120, 90, 255], "France".into()));
        d.add_item("Flèche", [200, 30, 30, 255], [0, 0, 0, 0], 4.0, Kind::Line { pts: vec![Pos::Geo { lon: 2.0, lat: 48.0 }, Pos::Geo { lon: 13.0, lat: 52.0 }], arrow_start: false, arrow_end: true, geodesic: true });
        d.add_item("Cercle", [30, 30, 200, 255], [30, 30, 200, 50], 2.0, Kind::Circle { center: Pos::Geo { lon: 2.3, lat: 48.8 }, radius: 500.0, unit: RadiusUnit::Km });
        export(&d, &data, std::path::Path::new(&format!("{out}/a.png")), Format::Png, 96.0, 90).unwrap();
        d.map.proj = crate::geo::Projection::Orthographic;
        d.map.zoom = 1.0;
        d.map.country_labels = false;
        export(&d, &data, std::path::Path::new(&format!("{out}/b.png")), Format::Png, 96.0, 90).unwrap();
        d.map.proj = crate::geo::Projection::Mollweide;
        d.map.center_lon = 0.0;
        d.map.center_lat = 0.0;
        export(&d, &data, std::path::Path::new(&format!("{out}/c.jpg")), Format::Jpg, 96.0, 85).unwrap();
        export(&d, &data, std::path::Path::new(&format!("{out}/c.svg")), Format::Svg, 96.0, 85).unwrap();
        d.map.proj = crate::geo::Projection::Polar;
        d.map.center_lat = 90.0;
        export(&d, &data, std::path::Path::new(&format!("{out}/polar.png")), Format::Png, 96.0, 90).unwrap();
        d.map.center_lat = -90.0;
        export(&d, &data, std::path::Path::new(&format!("{out}/polar_s.png")), Format::Png, 96.0, 90).unwrap();
    }

    #[test]
    #[ignore]
    fn arrows_png() {
        let out = std::env::var("ECARTE_OUT").expect("ECARTE_OUT");
        let data = Data::embedded_only();
        let mut d = Document::default();
        d.title.text = "Flèches et traits".into();
        d.map.zoom = 3.2;
        d.map.center_lon = 10.0;
        d.map.center_lat = 30.0;
        let g = |lon: f64, lat: f64| Pos::Geo { lon, lat };
        let mut add = |d: &mut Document, name: &str, stroke: Rgba, fill: Rgba, w: f32, pts: Vec<Pos>, s: bool, e: bool, line: LineStyle, head: ArrowHead, smooth: bool| {
            let id = d.add_item(name, stroke, fill, w, Kind::Line { pts, arrow_start: s, arrow_end: e, geodesic: false });
            let it = d.item_mut(id).unwrap();
            it.line = line;
            it.head = head;
            it.smooth = smooth;
        };
        add(&mut d, "Flux migratoires", [120, 20, 20, 255], [230, 80, 60, 230], 5.0, vec![g(-5.0, 14.0), g(0.0, 25.0), g(3.0, 40.0), g(5.0, 48.0)], false, true, LineStyle::Solid, ArrowHead::Flow, true);
        add(&mut d, "Échanges", [30, 60, 160, 255], [0, 0, 0, 0], 3.0, vec![g(30.0, 30.0), g(18.0, 38.0), g(13.0, 50.0)], true, true, LineStyle::Solid, ArrowHead::Triangle, true);
        add(&mut d, "Route", [20, 120, 40, 255], [0, 0, 0, 0], 3.0, vec![g(40.0, 15.0), g(50.0, 30.0), g(60.0, 22.0), g(70.0, 35.0)], false, true, LineStyle::Dotted, ArrowHead::Open, true);
        add(&mut d, "Front", [100, 0, 120, 255], [0, 0, 0, 0], 2.5, vec![g(-20.0, 55.0), g(0.0, 60.0), g(20.0, 58.0)], false, false, LineStyle::DashDot, ArrowHead::Triangle, false);
        add(&mut d, "Tirets", [0, 0, 0, 255], [0, 0, 0, 0], 2.0, vec![g(-30.0, 20.0), g(-15.0, 30.0)], false, true, LineStyle::Dashed, ArrowHead::Triangle, false);
        let id = d.add_item("Zone", [200, 100, 0, 255], [255, 200, 0, 80], 2.0, Kind::Circle { center: g(25.0, 5.0), radius: 900.0, unit: RadiusUnit::Km });
        d.item_mut(id).unwrap().line = LineStyle::Dotted;
        d.legend.visible = true;
        for it in d.items.clone() {
            let arrow = matches!(it.kind, Kind::Line { arrow_end: true, .. } | Kind::Line { arrow_start: true, .. });
            let c = if it.head == ArrowHead::Flow && it.fill[3] > 0 { it.fill } else { it.stroke };
            d.legend.entries.push((c, it.name.clone()));
            d.legend.patterns.push(Pattern::Solid);
            d.legend.syms.push(if matches!(it.kind, Kind::Circle { .. }) { LegendSym::Area } else { LegendSym::Line { style: it.line_style(), width: it.width, arrow, head: it.head } });
        }
        export(&d, &data, std::path::Path::new(&format!("{out}/arrows.png")), Format::Png, 96.0, 90).unwrap();
        export(&d, &data, std::path::Path::new(&format!("{out}/arrows.svg")), Format::Svg, 96.0, 90).unwrap();
    }
}

#[cfg(test)]
mod icon {
    #[test]
    #[ignore]
    fn make_icon_png() {
        let svg = std::fs::read_to_string("assets/ecarte.svg").unwrap();
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).unwrap();
        let mut pix = resvg::tiny_skia::Pixmap::new(48, 48).unwrap();
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(48.0 / 64.0, 48.0 / 64.0), &mut pix.as_mut());
        pix.save_png("assets/ecarte-48.png").unwrap();
    }
}

#[cfg(test)]
mod view_dump {
    use super::*;

    #[test]
    #[ignore]
    fn dump_view() {
        let out = std::env::var("ECARTE_OUT").unwrap();
        let g = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let data = Data::embedded_only();
        let mut d = Document::default();
        d.map.center_lon = g("CLON", 20.0);
        d.map.center_lat = g("CLAT", -15.0);
        d.map.zoom = g("ZOOM", 3.0);
        d.title.visible = false;
        export(&d, &data, std::path::Path::new(&format!("{out}/v.png")), Format::Png, 72.0, 90).unwrap();
    }
}

#[cfg(test)]
mod gallery {
    use super::*;

    /// ECARTE_OUT=dossier cargo test --release gallery -- --ignored
    #[test]
    #[ignore]
    fn projection_gallery() {
        let out = std::env::var("ECARTE_OUT").unwrap();
        let data = Data::embedded_only();
        for proj in crate::geo::Projection::ALL {
            for (clon, clat, z) in [(0.0, 0.0, 1.0), (150.0, 40.0, 1.0), (-100.0, -30.0, 1.6)] {
                let mut d = Document::default();
                d.map.proj = proj;
                d.map.center_lon = clon;
                d.map.center_lat = clat;
                d.map.zoom = z;
                d.title.text = format!("{proj:?} {clon} {clat} z{z}");
                let name = format!("{out}/{proj:?}_{clon}_{clat}.png");
                export(&d, &data, std::path::Path::new(&name), Format::Png, 48.0, 90).unwrap();
            }
        }
    }
}

#[cfg(test)]
mod import_manual {
    use super::*;
    use crate::doc::*;

    /// ECARTE_PDF=fichier ECARTE_OUT=dossier cargo test --release import_manual -- --ignored --nocapture
    #[test]
    #[ignore]
    fn import_pdf_and_overlay() {
        let out = std::env::var("ECARTE_OUT").unwrap();
        let src = std::env::var("ECARTE_PDF").unwrap();
        let t = std::time::Instant::now();
        let (mut img, pages) = crate::basemap::import(std::path::Path::new(&src), 0).expect("import");
        println!("import {:?} : {}x{} px, {pages} page(s), crop {:?}", t.elapsed(), img.w, img.h, img.crop);
        std::fs::write(format!("{out}/raw.png"), img.data.bytes.as_slice()).unwrap();
        let data = Data::embedded_only();
        let mut d = Document::default();
        d.map.proj = crate::geo::Projection::Bertin1953;
        d.title.text = "Import".into();
        let view = scene::View::new(&d);
        img.fit_to_frame(&view);
        d.map.image = Some(img);
        d.map.show_base = false;
        d.map.country_colors.insert("FRA".into(), [230, 120, 80, 255]);
        export(&d, &data, std::path::Path::new(&format!("{out}/fit.png")), Format::Png, 96.0, 90).unwrap();
        // calage : positions des marqueurs relevées sur fit.png (pixels de page)
        {
            let view = scene::View::new(&d);
            let img = d.map.image.as_mut().unwrap();
            for (name, lon, lat, x, y) in [
                ("Paris", 2.35, 48.86, 668.0, 497.0),
                ("Tokyo", 139.69, 35.69, 981.0, 260.0),
                ("Buenos Aires", -58.38, -34.6, 307.0, 716.0),
                ("Jakarta", 106.85, -6.2, 1122.0, 536.0),
                ("Los Angeles", -118.24, 34.05, 447.0, 218.0),
            ] {
                let (u, v) = img.page_to_px(&view, [x, y]).unwrap();
                img.points.push(crate::basemap::CtrlPoint { name: name.into(), lon, lat, u, v });
            }
            img.calibrate(&view).unwrap();
            println!("écart moyen {:?} km, affine {:?}", img.residual_km(), img.calib.affine);
        }
        // aplats au pot de peinture, avec motifs
        {
            let view = scene::View::new(&d);
            let img = d.map.image.clone().unwrap();
            for (x, y, col, pat) in [
                (450.0, 620.0, [80, 170, 80, 255], Pattern::Diag),
                (700.0, 590.0, [200, 60, 60, 255], Pattern::Dots),
                (900.0, 300.0, [240, 170, 60, 255], Pattern::Solid),
                (1300.0, 550.0, [60, 90, 200, 255], Pattern::Cross),
                (1000.0, 660.0, [120, 170, 230, 255], Pattern::Horizontal),
                (733.0, 515.0, [150, 60, 160, 255], Pattern::Grid),
                (810.0, 780.0, [230, 200, 60, 255], Pattern::DotsLarge),
            ] {
                let (u, v) = img.page_to_px(&view, [x, y]).unwrap();
                let t = std::time::Instant::now();
                let rings = crate::basemap::region_at(&img, u, v, 1).expect("zone");
                println!("zone ({x},{y}) : {} contours, {} sommets, {:?}", rings.len(), rings.iter().map(|r| r.len()).sum::<usize>(), t.elapsed());
                let (outer, holes) = crate::basemap::region_geo(&img, &rings);
                let to_pos = |r: Vec<(f64, f64)>| -> Vec<Pos> { r.into_iter().map(|(lon, lat)| Pos::Geo { lon, lat }).collect() };
                let pts = outer.map(to_pos).unwrap_or_default();
                let id = d.add_item("Aplat", [0, 0, 0, 0], col, 0.0, Kind::Polygon { pts, holes: holes.into_iter().map(to_pos).collect() });
                let it = d.item_mut(id).unwrap();
                it.pattern = pat;
                it.below = true;
            }
            d.map.graticule.show = false;
            d.legend.visible = true;
            d.legend.entries = vec![([80, 170, 80, 255], "Hachures".into()), ([200, 60, 60, 255], "Points".into()), ([60, 90, 200, 255], "Croisées".into())];
            d.legend.patterns = vec![Pattern::Diag, Pattern::Dots, Pattern::Cross];
            export(&d, &data, std::path::Path::new(&format!("{out}/aplats.png")), Format::Png, 96.0, 90).unwrap();
            export(&d, &data, std::path::Path::new(&format!("{out}/aplats.svg")), Format::Svg, 96.0, 90).unwrap();
            let mut m = d.clone();
            m.map.proj = crate::geo::Projection::Mollweide;
            export(&m, &data, std::path::Path::new(&format!("{out}/aplats_moll.png")), Format::Png, 96.0, 90).unwrap();
        }
        d.map.show_base = true;
        d.map.graticule.show = false;
        d.map.land = [255, 230, 150, 255];
        d.map.border = [220, 0, 0, 255];
        d.map.capitals.mode = crate::doc::CapMode::PointsAndNames;
        export(&d, &data, std::path::Path::new(&format!("{out}/calib.png")), Format::Png, 96.0, 90).unwrap();
        export(&d, &data, std::path::Path::new(&format!("{out}/calib.svg")), Format::Svg, 96.0, 90).unwrap();
        // reprojeté en Mercator
        d.map.proj = crate::geo::Projection::Mercator;
        export(&d, &data, std::path::Path::new(&format!("{out}/merc.png")), Format::Png, 72.0, 90).unwrap();
        // aller-retour JSON
        let back = Document::from_json(&d.to_json()).unwrap();
        assert_eq!(back, d);
    }
}
