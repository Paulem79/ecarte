//! Fonds de carte importés (PNG, JPG, SVG, PDF) : chargement, recadrage, calage
//! géographique (points de contrôle) et géométrie d'affichage.
//!
//! Une image est reliée au plan d'une projection par une transformation affine
//! pixel -> coordonnées projetées (`Calib`). Tant que la vue utilise la même projection
//! que le calage, l'image est simplement posée (exact, y compris ses marges). Sinon elle
//! est reprojetée par un maillage (pixel -> lon/lat -> nouvelle projection).
use crate::geo::{Params, Proj, Projection};
use crate::scene::{View, P};
use base64::Engine;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

// ------------------------------------------------------------ Octets partagés

/// Octets d'image (PNG ou JPEG) partagés : cloner un document (annuler/rétablir) ne
/// recopie pas l'image. Sérialisés en base64 dans le fichier `.ecarte`.
#[derive(Clone, Default)]
pub struct ImgBytes {
    pub bytes: Arc<Vec<u8>>,
    pub key: u64,
}

impl ImgBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut h);
        ImgBytes { key: h.finish(), bytes: Arc::new(bytes) }
    }
    pub fn is_jpeg(&self) -> bool {
        self.bytes.starts_with(&[0xFF, 0xD8])
    }
}

impl PartialEq for ImgBytes {
    fn eq(&self, o: &Self) -> bool {
        self.key == o.key && self.bytes.len() == o.bytes.len()
    }
}

impl std::fmt::Debug for ImgBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImgBytes({} octets)", self.bytes.len())
    }
}

impl Serialize for ImgBytes {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(self.bytes.as_slice()))
    }
}

impl<'de> Deserialize<'de> for ImgBytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let b = base64::engine::general_purpose::STANDARD.decode(s.as_bytes()).map_err(serde::de::Error::custom)?;
        Ok(ImgBytes::new(b))
    }
}

// ------------------------------------------------------------ Modèle

/// Point de calage : pixel (u, v) de l'image <-> lieu géographique.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CtrlPoint {
    pub name: String,
    pub lon: f64,
    pub lat: f64,
    pub u: f64,
    pub v: f64,
}

impl Default for CtrlPoint {
    fn default() -> Self {
        CtrlPoint { name: String::new(), lon: 0.0, lat: 0.0, u: 0.0, v: 0.0 }
    }
}

/// Projection de référence de l'image et transformation pixel -> plan projeté :
/// `x = a0·u + a1·v + a2`, `y = a3·u + a4·v + a5`.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Calib {
    pub proj: Projection,
    pub lon0: f64,
    pub lat0: f64,
    pub std1: f64,
    pub std2: f64,
    pub affine: [f64; 6],
}

impl Default for Calib {
    fn default() -> Self {
        Calib { proj: Projection::Mercator, lon0: 0.0, lat0: 0.0, std1: 30.0, std2: 60.0, affine: [1.0, 0.0, 0.0, 0.0, -1.0, 0.0] }
    }
}

impl Calib {
    pub fn params(&self) -> Params {
        Params { proj: self.proj, lon0: self.lon0, lat0: self.lat0, std1: self.std1, std2: self.std2 }
    }
    fn set_params(&mut self, p: Params) {
        self.proj = p.proj;
        self.lon0 = p.lon0;
        self.lat0 = p.lat0;
        self.std1 = p.std1;
        self.std2 = p.std2;
    }
    fn xy(&self, u: f64, v: f64) -> (f64, f64) {
        let a = self.affine;
        (a[0] * u + a[1] * v + a[2], a[3] * u + a[4] * v + a[5])
    }
    fn uv(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let a = self.affine;
        let det = a[0] * a[4] - a[1] * a[3];
        if det.abs() < 1e-18 {
            return None;
        }
        let (dx, dy) = (x - a[2], y - a[5]);
        Some(((a[4] * dx - a[1] * dy) / det, (a[0] * dy - a[3] * dx) / det))
    }
}

/// Les deux jeux de paramètres décrivent-ils le même plan projeté ? (les décalages de vue
/// ne comptent pas : seuls les paramètres qui déforment la carte).
fn same_plane(a: Params, b: Params) -> bool {
    if a.proj != b.proj {
        return false;
    }
    let eq = |x: f64, y: f64| (x - y).abs() < 1e-9;
    match a.proj {
        Projection::Bertin1953 => true,
        Projection::Polar => eq(a.lon0, b.lon0) && (a.lat0 >= 0.0) == (b.lat0 >= 0.0),
        Projection::Equirectangular | Projection::Mercator | Projection::Sinusoidal | Projection::Mollweide => eq(a.lon0, b.lon0),
        Projection::LambertConic => eq(a.lon0, b.lon0) && eq(a.lat0, b.lat0) && eq(a.std1, b.std1) && eq(a.std2, b.std2),
        _ => eq(a.lon0, b.lon0) && eq(a.lat0, b.lat0),
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseImage {
    pub name: String,
    /// Fichier d'origine (pour réimporter une autre page d'un PDF).
    pub source: String,
    pub page: usize,
    pub data: ImgBytes,
    pub w: u32,
    pub h: u32,
    /// Partie conservée : gauche, haut, droite, bas (fractions 0..1 de l'image).
    pub crop: [f32; 4],
    pub calib: Calib,
    pub points: Vec<CtrlPoint>,
    pub opacity: f32,
    pub visible: bool,
    /// Au-dessus du fond généré (sinon juste au-dessus des océans).
    pub above: bool,
    /// Rend transparents les pixels quasi blancs (le fond généré et les couleurs passent dessous).
    pub white_transparent: bool,
}

impl Default for BaseImage {
    fn default() -> Self {
        BaseImage {
            name: String::new(),
            source: String::new(),
            page: 0,
            data: ImgBytes::default(),
            w: 1,
            h: 1,
            crop: [0.0, 0.0, 1.0, 1.0],
            calib: Calib::default(),
            points: vec![],
            opacity: 1.0,
            visible: true,
            above: true,
            white_transparent: true,
        }
    }
}

impl BaseImage {
    /// Rectangle conservé en pixels (u0, v0, u1, v1).
    pub fn crop_px(&self) -> [f64; 4] {
        let c = self.crop;
        let (w, h) = (self.w as f64, self.h as f64);
        let u0 = (c[0].clamp(0.0, 1.0) as f64) * w;
        let v0 = (c[1].clamp(0.0, 1.0) as f64) * h;
        let u1 = (c[2].clamp(0.0, 1.0) as f64 * w).max(u0 + 1.0);
        let v1 = (c[3].clamp(0.0, 1.0) as f64 * h).max(v0 + 1.0);
        [u0, v0, u1, v1]
    }

    /// Pose la partie conservée de l'image au centre du cadre de la vue (sans déformation),
    /// dans la projection courante. Les points de calage sont conservés.
    pub fn fit_to_frame(&mut self, view: &View) {
        let [u0, v0, u1, v1] = self.crop_px();
        let (cw, ch) = (u1 - u0, v1 - v0);
        let f = view.frame;
        let k = (f[2] as f64 / cw).min(f[3] as f64 / ch);
        let ox = f[0] as f64 + (f[2] as f64 - cw * k) / 2.0 - u0 * k;
        let oy = f[1] as f64 + (f[3] as f64 - ch * k) / 2.0 - v0 * k;
        // page(u, v) = (ox + k u, oy + k v) puis page -> plan projeté
        let (x0, y0) = view.page_to_xy([ox as f32, oy as f32]);
        let (x1, _) = view.page_to_xy([(ox + 1000.0) as f32, oy as f32]);
        let s = (x1 - x0) / 1000.0; // unités projetées par pixel de page
        self.calib.set_params(view.params);
        self.calib.affine = [k * s, 0.0, x0, 0.0, -k * s, y0];
    }

    /// Recalcule la transformation à partir des points de calage (2 points : similitude ;
    /// 3 et plus : affine aux moindres carrés), dans la projection de la vue.
    /// Renvoie l'écart moyen en km.
    pub fn calibrate(&mut self, view: &View) -> Option<f64> {
        let proj = Proj::new(view.params);
        let obs: Vec<(f64, f64, f64, f64)> = self
            .points
            .iter()
            .filter_map(|p| proj.forward(p.lon, p.lat, false).map(|(x, y)| (p.u, p.v, x, y)))
            .collect();
        let a = fit(&obs)?;
        self.calib.set_params(view.params);
        self.calib.affine = a;
        Some(self.residual_km().unwrap_or(0.0))
    }

    /// Écart moyen (km, approximatif) entre les points de calage et leur position calée.
    pub fn residual_km(&self) -> Option<f64> {
        if self.points.len() < 3 {
            return None;
        }
        let proj = Proj::new(self.calib.params());
        let mut sum = 0.0;
        let mut n = 0;
        for p in &self.points {
            let (x, y) = self.calib.xy(p.u, p.v);
            if let Some((lo, la)) = proj.inverse(x, y) {
                sum += crate::geo::haversine_km((lo, la), (p.lon, p.lat));
                n += 1;
            }
        }
        if n == 0 { None } else { Some(sum / n as f64) }
    }

    /// Position sur la page d'un pixel de l'image.
    /// Pixel de l'image -> (lon, lat), par le calage (ou la pose dans le cadre).
    pub fn px_to_geo(&self, u: f64, v: f64) -> Option<(f64, f64)> {
        let (x, y) = self.calib.xy(u, v);
        let proj = Proj::new(self.calib.params());
        // Aller-retour : rejette les points hors du globe (longitude repliée, hors domaine).
        let (lo, la) = proj.inverse(x, y)?;
        let (x2, y2) = proj.forward(lo, la, false)?;
        ((x2 - x).abs() + (y2 - y).abs() < 1e-6 && lo.is_finite() && la.is_finite()).then_some((lo, la))
    }
    pub fn px_to_page(&self, view: &View, u: f64, v: f64) -> Option<P> {
        let (x, y) = self.calib.xy(u, v);
        if same_plane(view.params, self.calib.params()) {
            return Some(view.xy_to_page(x, y));
        }
        let (lon, lat) = Proj::new(self.calib.params()).inverse(x, y)?;
        view.project(lon, lat, false)
    }

    /// Pixel de l'image sous un point de la page (pour placer un point de calage).
    pub fn page_to_px(&self, view: &View, p: P) -> Option<(f64, f64)> {
        if same_plane(view.params, self.calib.params()) {
            let (x, y) = view.page_to_xy(p);
            return self.calib.uv(x, y);
        }
        let (lon, lat) = view.unproject(p)?;
        let (x, y) = Proj::new(self.calib.params()).forward(lon, lat, false)?;
        self.calib.uv(x, y)
    }
}

/// Ajuste la transformation pixel -> plan. `obs` = (u, v, x, y).
pub fn fit(obs: &[(f64, f64, f64, f64)]) -> Option<[f64; 6]> {
    match obs.len() {
        0 | 1 => None,
        2 => {
            // Similitude (avec retournement vertical : v descend, y monte) :
            // x + i y = a (u - i v) + b
            let (w0, w1) = ((obs[0].0, -obs[0].1), (obs[1].0, -obs[1].1));
            let (z0, z1) = ((obs[0].2, obs[0].3), (obs[1].2, obs[1].3));
            let (dw, dz) = ((w1.0 - w0.0, w1.1 - w0.1), (z1.0 - z0.0, z1.1 - z0.1));
            let n = dw.0 * dw.0 + dw.1 * dw.1;
            if n < 1e-12 {
                return None;
            }
            let (ar, ai) = ((dz.0 * dw.0 + dz.1 * dw.1) / n, (dz.1 * dw.0 - dz.0 * dw.1) / n);
            let (br, bi) = (z0.0 - (ar * w0.0 - ai * w0.1), z0.1 - (ar * w0.1 + ai * w0.0));
            // a·(u - i v) = (ar u + ai v) + i (ai u - ar v)
            Some([ar, ai, br, ai, -ar, bi])
        }
        _ => {
            // Moindres carrés : [u v 1] · (a0 a1 a2) = x, idem pour y.
            let mut m = [[0.0f64; 3]; 3];
            let (mut bx, mut by) = ([0.0f64; 3], [0.0f64; 3]);
            for &(u, v, x, y) in obs {
                let r = [u, v, 1.0];
                for i in 0..3 {
                    for j in 0..3 {
                        m[i][j] += r[i] * r[j];
                    }
                    bx[i] += r[i] * x;
                    by[i] += r[i] * y;
                }
            }
            let sx = solve3(m, bx)?;
            let sy = solve3(m, by)?;
            Some([sx[0], sx[1], sx[2], sy[0], sy[1], sy[2]])
        }
    }
}

fn solve3(m: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(m);
    if d.abs() < 1e-12 * (1.0 + m[0][0].abs() * m[1][1].abs()) {
        return None;
    }
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        let mut mk = m;
        for i in 0..3 {
            mk[i][k] = b[i];
        }
        *o = det(mk) / d;
    }
    Some(out)
}

// ------------------------------------------------------------ Géométrie d'affichage

#[derive(Clone, Debug)]
pub struct ImagePrim {
    pub data: ImgBytes,
    pub w: u32,
    pub h: u32,
    pub verts: Vec<P>,
    /// Coordonnées de texture 0..1 dans l'image entière.
    pub uvs: Vec<[f32; 2]>,
    pub idx: Vec<u32>,
    pub opacity: f32,
    pub white_transparent: bool,
    /// Pixel -> page lorsque l'image est simplement posée (export SVG exact).
    pub affine: Option<[f64; 6]>,
    pub crop_px: [f64; 4],
    /// Cadre de la carte (zone rastérisée pour l'export d'une image reprojetée).
    pub frame: [f32; 4],
}

pub fn image_prim(view: &View, img: &BaseImage) -> Option<ImagePrim> {
    if !img.visible || img.data.bytes.is_empty() {
        return None;
    }
    let [u0, v0, u1, v1] = img.crop_px();
    let (w, h) = (img.w as f64, img.h as f64);
    let mut prim = ImagePrim {
        data: img.data.clone(),
        w: img.w,
        h: img.h,
        verts: vec![],
        uvs: vec![],
        idx: vec![],
        opacity: img.opacity.clamp(0.0, 1.0),
        white_transparent: img.white_transparent,
        affine: None,
        crop_px: [u0, v0, u1, v1],
        frame: view.frame,
    };
    if same_plane(view.params, img.calib.params()) {
        // Composition plan -> page (linéaire) avec l'affine pixel -> plan.
        let o = view.xy_to_page(0.0, 0.0);
        let e = view.xy_to_page(1.0, 0.0);
        let s = (e[0] - o[0]) as f64;
        let a = img.calib.affine;
        let pa = [s * a[0], s * a[1], o[0] as f64 + s * a[2], -s * a[3], -s * a[4], o[1] as f64 - s * a[5]];
        let to_page = |u: f64, v: f64| [(pa[0] * u + pa[1] * v + pa[2]) as f32, (pa[3] * u + pa[4] * v + pa[5]) as f32];
        for (u, v) in [(u0, v0), (u1, v0), (u1, v1), (u0, v1)] {
            prim.verts.push(to_page(u, v));
            prim.uvs.push([(u / w) as f32, (v / h) as f32]);
        }
        prim.idx = vec![0, 1, 2, 0, 2, 3];
        prim.affine = Some(pa);
        return Some(prim);
    }
    // Reprojection par maillage.
    let src = Proj::new(img.calib.params());
    let n = 64usize;
    let mut ok: Vec<bool> = Vec::with_capacity((n + 1) * (n + 1));
    for j in 0..=n {
        for i in 0..=n {
            let u = u0 + (u1 - u0) * i as f64 / n as f64;
            let v = v0 + (v1 - v0) * j as f64 / n as f64;
            let (x, y) = img.calib.xy(u, v);
            let q = src.inverse(x, y).and_then(|(lo, la)| view.project(lo, la, false));
            ok.push(q.is_some());
            prim.verts.push(q.unwrap_or([0.0, 0.0]));
            prim.uvs.push([(u / w) as f32, (v / h) as f32]);
        }
    }
    let f = view.frame;
    let max_edge = (f[2].max(f[3]) * 0.2).max(1.0);
    let id = |i: usize, j: usize| j * (n + 1) + i;
    for j in 0..n {
        for i in 0..n {
            let q = [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)];
            if !q.iter().all(|&k| ok[k]) {
                continue;
            }
            let p: Vec<P> = q.iter().map(|&k| prim.verts[k]).collect();
            let long = (0..4).any(|k| {
                let (a, b) = (p[k], p[(k + 1) % 4]);
                (a[0] - b[0]).hypot(a[1] - b[1]) > max_edge
            });
            if long {
                continue; // maille à cheval sur une coupure
            }
            prim.idx.extend([q[0], q[1], q[2], q[0], q[2], q[3]].map(|k| k as u32));
        }
    }
    if prim.idx.is_empty() { None } else { Some(prim) }
}

// ------------------------------------------------------------ Décodage (avec cache)

type Decoded = Arc<image::RgbaImage>;

/// Image décodée (et pixels blancs rendus transparents si demandé). Garde un petit cache.
pub fn decoded(data: &ImgBytes, white_transparent: bool) -> Option<Decoded> {
    static CACHE: OnceLock<Mutex<HashMap<(u64, bool), Decoded>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(d) = cache.lock().ok()?.get(&(data.key, white_transparent)) {
        return Some(d.clone());
    }
    let mut img = image::load_from_memory(&data.bytes).ok()?.to_rgba8();
    if white_transparent {
        for p in img.pixels_mut() {
            // Fondu progressif entre 200 (opaque) et 245 (transparent) sur la composante la plus sombre.
            let m = p[0].min(p[1]).min(p[2]) as f32;
            let k = ((245.0 - m) / 45.0).clamp(0.0, 1.0);
            p[3] = (p[3] as f32 * k) as u8;
        }
    }
    let d = Arc::new(img);
    if let Ok(mut c) = cache.lock() {
        if c.len() >= 4 {
            c.clear();
        }
        c.insert((data.key, white_transparent), d.clone());
    }
    Some(d)
}

fn encode_png(img: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Élément SVG `<image>` (posé par transformation, ou reprojeté puis rastérisé).
pub fn svg_element(p: &ImagePrim) -> Option<String> {
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let op = if p.opacity < 0.999 { format!(" opacity=\"{:.3}\"", p.opacity) } else { String::new() };
    if let Some(a) = p.affine {
        let [u0, v0, u1, v1] = p.crop_px;
        let full = u0 < 0.5 && v0 < 0.5 && u1 > p.w as f64 - 0.5 && v1 > p.h as f64 - 0.5;
        let (href, cw, ch) = if full && !p.white_transparent {
            let mime = if p.data.is_jpeg() { "image/jpeg" } else { "image/png" };
            (format!("data:{mime};base64,{}", b64(&p.data.bytes)), p.w as f64, p.h as f64)
        } else {
            let img = decoded(&p.data, p.white_transparent)?;
            let (x, y) = (u0.floor() as u32, v0.floor() as u32);
            let (cw, ch) = (((u1 - x as f64).ceil() as u32).min(p.w - x).max(1), ((v1 - y as f64).ceil() as u32).min(p.h - y).max(1));
            let sub = image::imageops::crop_imm(img.as_ref(), x, y, cw, ch).to_image();
            (format!("data:image/png;base64,{}", b64(&encode_png(&sub)?)), cw as f64, ch as f64)
        };
        let (ox, oy) = (u0.floor(), v0.floor());
        let (e, f) = (a[0] * ox + a[1] * oy + a[2], a[3] * ox + a[4] * oy + a[5]);
        return Some(format!(
            "<image width=\"{cw}\" height=\"{ch}\" preserveAspectRatio=\"none\" transform=\"matrix({:.6} {:.6} {:.6} {:.6} {:.3} {:.3})\"{op} href=\"{href}\"/>\n",
            a[0], a[3], a[1], a[4], e, f
        ));
    }
    // Image reprojetée : rastérisation logicielle du maillage sur la zone du cadre.
    let src = decoded(&p.data, p.white_transparent)?;
    let fr = p.frame;
    let k = (2.0f32).min(4000.0 / fr[2].max(1.0)).max(0.25);
    // Réduit d'abord l'image si elle est bien plus fine que la cible : un échantillonnage au
    // plus proche sur une image trop grande transformerait les traits fins en pointillés.
    let vb = p.verts.iter().fold([f32::MAX, f32::MIN], |b, v| [b[0].min(v[0]), b[1].max(v[0])]);
    let target_w = ((vb[1] - vb[0]) * k).max(1.0) as f64;
    let ratio = target_w / (p.crop_px[2] - p.crop_px[0]).max(1.0);
    let src = if ratio < 0.6 {
        let r = (ratio * 1.5).min(1.0);
        Arc::new(image::imageops::resize(
            src.as_ref(),
            ((src.width() as f64 * r) as u32).max(1),
            ((src.height() as f64 * r) as u32).max(1),
            image::imageops::FilterType::Triangle,
        ))
    } else {
        src
    };
    let (rw, rh) = ((fr[2] * k).ceil().max(1.0) as u32, (fr[3] * k).ceil().max(1.0) as u32);
    let mut out = image::RgbaImage::new(rw, rh);
    let to_r = |q: P| [(q[0] - fr[0]) * k, (q[1] - fr[1]) * k];
    for t in p.idx.chunks_exact(3) {
        let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
        let (pa, pb, pc) = (to_r(p.verts[a]), to_r(p.verts[b]), to_r(p.verts[c]));
        let det = (pb[1] - pc[1]) * (pa[0] - pc[0]) + (pc[0] - pb[0]) * (pa[1] - pc[1]);
        if det.abs() < 1e-9 {
            continue;
        }
        let x0 = pa[0].min(pb[0]).min(pc[0]).floor().max(0.0) as u32;
        let x1 = (pa[0].max(pb[0]).max(pc[0]).ceil() as u32).min(rw);
        let y0 = pa[1].min(pb[1]).min(pc[1]).floor().max(0.0) as u32;
        let y1 = (pa[1].max(pb[1]).max(pc[1]).ceil() as u32).min(rh);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let l1 = ((pb[1] - pc[1]) * (px - pc[0]) + (pc[0] - pb[0]) * (py - pc[1])) / det;
                let l2 = ((pc[1] - pa[1]) * (px - pc[0]) + (pa[0] - pc[0]) * (py - pc[1])) / det;
                let l3 = 1.0 - l1 - l2;
                if l1 < -1e-4 || l2 < -1e-4 || l3 < -1e-4 {
                    continue;
                }
                let (ua, ub, uc) = (p.uvs[a], p.uvs[b], p.uvs[c]);
                let u = (l1 * ua[0] + l2 * ub[0] + l3 * uc[0]) * src.width() as f32;
                let v = (l1 * ua[1] + l2 * ub[1] + l3 * uc[1]) * src.height() as f32;
                let (su, sv) = ((u as u32).min(src.width() - 1), (v as u32).min(src.height() - 1));
                out.put_pixel(x, y, *src.get_pixel(su, sv));
            }
        }
    }
    Some(format!(
        "<image x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" preserveAspectRatio=\"none\"{op} href=\"data:image/png;base64,{}\"/>\n",
        fr[0],
        fr[1],
        fr[2],
        fr[3],
        b64(&encode_png(&out)?)
    ))
}

// ------------------------------------------------------------ Import

/// Côté le plus long visé pour la rastérisation des PDF et SVG.
const RASTER_SIDE: f32 = 3200.0;
/// Au-delà, une image est réduite (mémoire, taille des textures).
const MAX_SIDE: u32 = 6000;

pub fn is_importable(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "svg" | "pdf")
}

/// Charge un fond depuis un fichier. Pour un PDF, `page` (0 = première) ; renvoie aussi le
/// nombre de pages.
pub fn import(path: &Path, page: usize) -> Result<(BaseImage, usize), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let (data, pages) = match ext.as_str() {
        "pdf" => render_pdf(bytes, page)?,
        "svg" => (render_svg(&bytes)?, 1),
        _ => (bytes, 1),
    };
    let img = image::load_from_memory(&data).map_err(|e| format!("image illisible : {e}"))?;
    let (mut w, mut h) = (img.width(), img.height());
    let data = if w.max(h) > MAX_SIDE {
        let k = MAX_SIDE as f32 / w.max(h) as f32;
        let small = img.resize((w as f32 * k) as u32, (h as f32 * k) as u32, image::imageops::FilterType::Triangle).to_rgba8();
        w = small.width();
        h = small.height();
        encode_png(&small).ok_or("encodage impossible")?
    } else {
        data
    };
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("fond").to_string();
    let mut b = BaseImage { name, source: path.display().to_string(), page, data: ImgBytes::new(data), w, h, ..Default::default() };
    if let Some(c) = detect_frame(&image::load_from_memory(&b.data.bytes).map_err(|e| e.to_string())?.to_rgba8()) {
        b.crop = c;
    }
    Ok((b, pages))
}

fn render_pdf(bytes: Vec<u8>, page: usize) -> Result<(Vec<u8>, usize), String> {
    use hayro::hayro_interpret::InterpreterSettings;
    use hayro::hayro_syntax::Pdf;
    use hayro::vello_cpu::color::palette::css::WHITE;
    use hayro::{PixmapSettings, RenderCache, RenderSettings};
    let pdf = Pdf::new(bytes).map_err(|e| format!("PDF illisible : {e:?}"))?;
    let pages = pdf.pages();
    let n = pages.len();
    let pg = pages.get(page.min(n.saturating_sub(1))).ok_or("PDF sans page")?;
    let (pw, ph) = pg.render_dimensions();
    let k = (RASTER_SIDE / pw.max(ph).max(1.0)).clamp(0.5, 8.0);
    let cache = RenderCache::new();
    let pix = hayro::render(
        pg,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings { x_scale: k, y_scale: k, bg_color: WHITE },
    );
    Ok((pix.into_png().map_err(|e| format!("{e:?}"))?, n))
}

fn render_svg(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut opt = resvg::usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_data(bytes, &opt).map_err(|e| format!("SVG illisible : {e}"))?;
    let s = tree.size();
    let k = RASTER_SIDE / s.width().max(s.height()).max(1.0);
    let (w, h) = ((s.width() * k).ceil() as u32, (s.height() * k).ceil() as u32);
    let mut pix = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("SVG trop grand")?;
    pix.fill(resvg::tiny_skia::Color::WHITE);
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(k, k), &mut pix.as_mut());
    pix.encode_png().map_err(|e| e.to_string())
}

/// Cherche le cadre de la carte : deux grands traits verticaux sombres qui se font face
/// (cadre d'un fond scolaire au milieu d'une page d'énoncé). À défaut, retire les marges
/// blanches. Renvoie (gauche, haut, droite, bas) en fractions.
pub fn detect_frame(img: &image::RgbaImage) -> Option<[f32; 4]> {
    let (w0, h0) = (img.width(), img.height());
    if w0 < 8 || h0 < 8 {
        return None;
    }
    let step = ((w0.max(h0) as f32 / 1400.0).ceil() as u32).max(1);
    let (w, h) = (w0 / step, h0 / step);
    let dark = |x: u32, y: u32| {
        let p = img.get_pixel((x * step).min(w0 - 1), (y * step).min(h0 - 1));
        let a = p[3] as u32;
        let l = (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
        a > 128 && l < 120
    };
    // Plus long trait vertical (trous de 2 px tolérés) de chaque colonne.
    let mut cols: Vec<(u32, u32, u32)> = Vec::new();
    for x in 0..w {
        let (mut best, mut start, mut gap, mut cur) = ((0, 0), None::<u32>, 0, 0u32);
        for y in 0..h {
            if dark(x, y) {
                if start.is_none() {
                    start = Some(y);
                }
                cur = y;
                gap = 0;
            } else if let Some(s) = start {
                gap += 1;
                if gap > 2 {
                    if cur - s > best.1 - best.0 {
                        best = (s, cur);
                    }
                    start = None;
                }
            }
        }
        if let Some(s) = start {
            if cur - s > best.1 - best.0 {
                best = (s, cur);
            }
        }
        if best.1 - best.0 >= h * 3 / 10 {
            cols.push((x, best.0, best.1));
        }
    }
    let mut found: Option<(f32, [u32; 4])> = None;
    let tol = (h / 30).max(2);
    for (i, a) in cols.iter().enumerate() {
        for b in cols.iter().skip(i + 1) {
            if b.0 < a.0 + w / 5 || a.1.abs_diff(b.1) > tol || a.2.abs_diff(b.2) > tol {
                continue;
            }
            let r = [a.0, a.1.max(b.1), b.0, a.2.min(b.2)];
            let area = (r[2] - r[0]) as f32 * (r[3] - r[1]) as f32;
            if found.is_none_or(|(fa, _)| area > fa) {
                found = Some((area, r));
            }
        }
    }
    if let Some((_, r)) = found {
        // On rentre de quelques pixels pour exclure le trait du cadre.
        let m = 2;
        return Some([
            ((r[0] + m) * step) as f32 / w0 as f32,
            ((r[1] + m) * step) as f32 / h0 as f32,
            ((r[2].saturating_sub(m)) * step) as f32 / w0 as f32,
            ((r[3].saturating_sub(m)) * step) as f32 / h0 as f32,
        ]);
    }
    // Repli : boîte englobante du contenu non blanc.
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel(x * step, y * step);
            if p[3] > 20 && p[0].min(p[1]).min(p[2]) < 235 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let pad = 2;
    Some([
        (x0.saturating_sub(pad) * step) as f32 / w0 as f32,
        (y0.saturating_sub(pad) * step) as f32 / h0 as f32,
        (((x1 + pad) * step).min(w0)) as f32 / w0 as f32,
        (((y1 + pad) * step).min(h0)) as f32 / h0 as f32,
    ])
}

// ------------------------------------------------------------ Aplats (pot de peinture)

/// Zone fermée de l'image autour du pixel (u, v), comme un pot de peinture : pixels de
/// couleur proche de celle du point cliqué, bornés par les traits. `gap` referme les
/// petites coupures des traits (px). Renvoie des contours en pixels de l'image (le premier
/// est l'extérieur, les suivants des trous ; règle pair-impair), déjà simplifiés.
pub fn region_at(img: &BaseImage, u: f64, v: f64, gap: u32) -> Option<Vec<Vec<[f64; 2]>>> {
    let src = decoded(&img.data, false)?;
    let [cu0, cv0, cu1, cv1] = img.crop_px();
    let (iw, ih) = (src.width() as i64, src.height() as i64);
    let x0 = (cu0.floor() as i64).clamp(0, iw - 1);
    let y0 = (cv0.floor() as i64).clamp(0, ih - 1);
    let x1 = (cu1.ceil() as i64).clamp(x0 + 1, iw);
    let y1 = (cv1.ceil() as i64).clamp(y0 + 1, ih);
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let (cx, cy) = (u.floor() as i64 - x0, v.floor() as i64 - y0);
    if cx < 0 || cy < 0 || cx >= w as i64 || cy >= h as i64 {
        return None;
    }
    let px = |x: usize, y: usize| -> [i32; 4] {
        let p = src.get_pixel((x0 + x as i64) as u32, (y0 + y as i64) as u32).0;
        // pixels transparents = blanc
        let a = p[3] as i32;
        let m = |c: u8| (c as i32 * a + 255 * (255 - a)) / 255;
        [m(p[0]), m(p[1]), m(p[2]), a]
    };
    let dark = |c: [i32; 4]| c[0] * 30 + c[1] * 59 + c[2] * 11 < 100 * 150;
    // Point de départ : le pixel cliqué, ou le pixel libre le plus proche (clic sur un trait).
    let nearest = |rmax: i64, ok: &dyn Fn(usize, usize) -> bool| -> Option<(usize, usize)> {
        for r in 0..=rmax {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let (x, y) = (cx + dx, cy + dy);
                    if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 && ok(x as usize, y as usize) {
                        return Some((x as usize, y as usize));
                    }
                }
            }
        }
        None
    };
    let (sx, sy) = nearest(8, &|x, y| !dark(px(x, y)))?;
    // Couleur de référence : médiane des pixels clairs autour du clic (un pixel isolé près
    // d'un trait est souvent grisé par l'anticrénelage).
    let c0 = {
        let mut v: Vec<[i32; 4]> = Vec::new();
        for dy in -3i64..=3 {
            for dx in -3i64..=3 {
                let (x, y) = (sx as i64 + dx, sy as i64 + dy);
                if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 {
                    let c = px(x as usize, y as usize);
                    if !dark(c) {
                        v.push(c);
                    }
                }
            }
        }
        v.sort_by_key(|c| c[0] * 30 + c[1] * 59 + c[2] * 11);
        v[v.len() / 2]
    };
    let n = w * h;
    let mut blocked: Vec<bool> = (0..n)
        .map(|i| {
            let c = px(i % w, i / w);
            dark(c) || (0..3).any(|k| (c[k] - c0[k]).abs() > 48)
        })
        .collect();
    // Referme les coupures : épaissit les traits de `gap` px.
    if gap > 0 {
        blocked = dilate(&blocked, w, h, gap as usize, None);
    }
    let (sx, sy) = nearest(8 + gap as i64, &|x, y| !blocked[y * w + x])?;
    // Remplissage 4-connexe.
    let mut mask = vec![false; n];
    let mut stack = vec![sy * w + sx];
    mask[sy * w + sx] = true;
    let (mut bx0, mut by0, mut bx1, mut by1) = (sx, sy, sx, sy);
    let mut area = 0usize;
    while let Some(i) = stack.pop() {
        area += 1;
        let (x, y) = (i % w, i / w);
        bx0 = bx0.min(x);
        bx1 = bx1.max(x);
        by0 = by0.min(y);
        by1 = by1.max(y);
        let mut go = |j: usize| {
            if !mask[j] && !blocked[j] {
                mask[j] = true;
                stack.push(j);
            }
        };
        if x > 0 {
            go(i - 1);
        }
        if x + 1 < w {
            go(i + 1);
        }
        if y > 0 {
            go(i - w);
        }
        if y + 1 < h {
            go(i + w);
        }
    }
    if area < 4 {
        return None;
    }
    // Bouche les petits trous (noms, symboles de villes) : composantes du complément qui ne
    // touchent pas le bord de la boîte englobante et restent petites.
    let small = (area / 30).max(1500);
    let (bx0, by0) = (bx0.saturating_sub(1), by0.saturating_sub(1));
    let (bx1, by1) = ((bx1 + 1).min(w - 1), (by1 + 1).min(h - 1));
    let mut seen = vec![false; n];
    for y in by0..=by1 {
        for x in bx0..=bx1 {
            let i = y * w + x;
            if mask[i] || seen[i] {
                continue;
            }
            let mut comp = vec![i];
            let mut k = 0;
            let mut border = false;
            seen[i] = true;
            while k < comp.len() {
                let j = comp[k];
                k += 1;
                let (jx, jy) = (j % w, j / w);
                if jx == bx0 || jx == bx1 || jy == by0 || jy == by1 {
                    border = true;
                }
                for (ok, nj) in [(jx > bx0, j.wrapping_sub(1)), (jx < bx1, j + 1), (jy > by0, j.wrapping_sub(w)), (jy < by1, j + w)] {
                    if ok && !mask[nj] && !seen[nj] {
                        seen[nj] = true;
                        comp.push(nj);
                    }
                }
            }
            if !border && comp.len() <= small {
                for j in comp {
                    mask[j] = true;
                }
            }
        }
    }
    // Étend la zone sous les traits voisins (jusqu'à leur milieu environ) : pas de liseré
    // blanc entre l'aplat et le trait dessiné par-dessus.
    let raw: Vec<bool> = (0..n).map(|i| blocked[i] && !mask[i]).collect();
    let mask = dilate(&mask, w, h, gap as usize + 2, Some(&raw));
    let rings = trace(&mask, w, h);
    let mut out: Vec<Vec<[f64; 2]>> = rings
        .into_iter()
        .map(|r| simplify_closed(&r.iter().map(|p| [p[0] as f64 + x0 as f64, p[1] as f64 + y0 as f64]).collect::<Vec<_>>(), 0.9))
        .filter(|r| r.len() >= 3 && ring_area(r).abs() >= 6.0)
        .collect();
    out.sort_by(|a, b| ring_area(b).abs().total_cmp(&ring_area(a).abs()));
    if out.is_empty() { None } else { Some(out) }
}

/// Contours d'une zone (pixels) -> (extérieur, trous) en (lon, lat). Si l'extérieur sort
/// du globe (zone « océan » d'une image sans bord du monde), il est remplacé par `None` :
/// la zone est alors « tout le globe sauf les trous ».
pub fn region_geo(img: &BaseImage, rings: &[Vec<[f64; 2]>]) -> (Option<Vec<(f64, f64)>>, Vec<Vec<(f64, f64)>>) {
    let conv = |r: &Vec<[f64; 2]>| -> Option<Vec<(f64, f64)>> {
        let g: Vec<(f64, f64)> = r.iter().filter_map(|q| img.px_to_geo(q[0], q[1])).collect();
        (g.len() * 10 >= r.len() * 9 && g.len() >= 3).then_some(g)
    };
    let outer = rings.first().and_then(conv);
    let holes = rings.iter().skip(1).filter_map(conv).collect();
    (outer, holes)
}

/// Dilatation carrée de rayon `r` (séparable). Si `only` est donné, ne gagne que ces pixels.
fn dilate(m: &[bool], w: usize, h: usize, r: usize, only: Option<&[bool]>) -> Vec<bool> {
    if r == 0 {
        return m.to_vec();
    }
    let mut tmp = vec![false; m.len()];
    for y in 0..h {
        let row = &m[y * w..(y + 1) * w];
        let mut last: i64 = -(r as i64) - 1;
        // passe gauche->droite puis droite->gauche avec la distance au dernier pixel vrai
        for x in 0..w {
            if row[x] {
                last = x as i64;
            }
            if x as i64 - last <= r as i64 {
                tmp[y * w + x] = true;
            }
        }
        let mut next: i64 = (w + r + 1) as i64;
        for x in (0..w).rev() {
            if row[x] {
                next = x as i64;
            }
            if next - x as i64 <= r as i64 {
                tmp[y * w + x] = true;
            }
        }
    }
    let mut out = vec![false; m.len()];
    for x in 0..w {
        let mut last: i64 = -(r as i64) - 1;
        for y in 0..h {
            if tmp[y * w + x] {
                last = y as i64;
            }
            if y as i64 - last <= r as i64 {
                out[y * w + x] = true;
            }
        }
        let mut next: i64 = (h + r + 1) as i64;
        for y in (0..h).rev() {
            if tmp[y * w + x] {
                next = y as i64;
            }
            if next - y as i64 <= r as i64 {
                out[y * w + x] = true;
            }
        }
    }
    if let Some(o) = only {
        for i in 0..out.len() {
            out[i] = m[i] || (out[i] && o[i]);
        }
    }
    out
}

/// Contours d'un masque le long des bords de pixels (sommets aux coins des pixels).
fn trace(mask: &[bool], w: usize, h: usize) -> Vec<Vec<[i32; 2]>> {
    let at = |x: i64, y: i64| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && mask[y as usize * w + x as usize];
    let vid = |x: i64, y: i64| (y as u64) * (w as u64 + 1) + x as u64;
    let mut edges: Vec<(u64, u64)> = Vec::new();
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            if !at(x, y) {
                continue;
            }
            if !at(x, y - 1) {
                edges.push((vid(x, y), vid(x + 1, y)));
            }
            if !at(x + 1, y) {
                edges.push((vid(x + 1, y), vid(x + 1, y + 1)));
            }
            if !at(x, y + 1) {
                edges.push((vid(x + 1, y + 1), vid(x, y + 1)));
            }
            if !at(x - 1, y) {
                edges.push((vid(x, y + 1), vid(x, y)));
            }
        }
    }
    edges.sort_unstable();
    let mut used = vec![false; edges.len()];
    let find = |v: u64, used: &[bool]| -> Option<usize> {
        let mut i = edges.partition_point(|e| e.0 < v);
        while i < edges.len() && edges[i].0 == v {
            if !used[i] {
                return Some(i);
            }
            i += 1;
        }
        None
    };
    let coord = |v: u64| [(v % (w as u64 + 1)) as i32, (v / (w as u64 + 1)) as i32];
    let mut rings = Vec::new();
    for s in 0..edges.len() {
        if used[s] {
            continue;
        }
        used[s] = true;
        let start = edges[s].0;
        let mut ring = vec![coord(start)];
        let mut cur = edges[s].1;
        while cur != start {
            ring.push(coord(cur));
            match find(cur, &used) {
                Some(e) => {
                    used[e] = true;
                    cur = edges[e].1;
                }
                None => break,
            }
        }
        // ne garde que les changements de direction
        let n = ring.len();
        let r: Vec<[i32; 2]> = (0..n)
            .filter(|&i| {
                let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
                (b[0] - a[0]) * (c[1] - b[1]) != (b[1] - a[1]) * (c[0] - b[0])
            })
            .map(|i| ring[i])
            .collect();
        if r.len() >= 3 {
            rings.push(r);
        }
    }
    rings
}

fn ring_area(r: &[[f64; 2]]) -> f64 {
    let n = r.len();
    (0..n).map(|i| r[i][0] * r[(i + 1) % n][1] - r[(i + 1) % n][0] * r[i][1]).sum::<f64>() / 2.0
}

/// Douglas-Peucker sur un contour fermé.
fn simplify_closed(r: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    if r.len() < 4 {
        return r.to_vec();
    }
    let far = (1..r.len())
        .max_by(|&a, &b| {
            let d = |i: usize| (r[i][0] - r[0][0]).powi(2) + (r[i][1] - r[0][1]).powi(2);
            d(a).total_cmp(&d(b))
        })
        .unwrap();
    let mut a = dp(&r[..=far], tol);
    let mut tail: Vec<[f64; 2]> = r[far..].to_vec();
    tail.push(r[0]);
    let b = dp(&tail, tol);
    a.pop();
    a.extend_from_slice(&b[..b.len() - 1]);
    a
}

fn dp(pts: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    let n = pts.len();
    if n <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((i, j)) = stack.pop() {
        let (a, b) = (pts[i], pts[j]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = (dx * dx + dy * dy).sqrt().max(1e-12);
        let mut best = (0.0, 0);
        for (k, p) in pts.iter().enumerate().take(j).skip(i + 1) {
            let d = ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / l;
            if d > best.0 {
                best = (d, k);
            }
        }
        if best.0 > tol {
            keep[best.1] = true;
            stack.push((i, best.1));
            stack.push((best.1, j));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_similarity_and_affine() {
        // x = 2u + 1, y = -2v + 3
        let f = |u: f64, v: f64| (u, v, 2.0 * u + 1.0, -2.0 * v + 3.0);
        let a = fit(&[f(0.0, 0.0), f(10.0, 5.0)]).unwrap();
        for (u, v) in [(3.0, 7.0), (100.0, -4.0)] {
            let (x, y) = (a[0] * u + a[1] * v + a[2], a[3] * u + a[4] * v + a[5]);
            assert!((x - (2.0 * u + 1.0)).abs() < 1e-9 && (y - (-2.0 * v + 3.0)).abs() < 1e-9, "{a:?}");
        }
        let a = fit(&[f(0.0, 0.0), f(10.0, 5.0), f(-3.0, 8.0), f(4.0, 4.0)]).unwrap();
        assert!((a[0] - 2.0).abs() < 1e-9 && a[1].abs() < 1e-9 && (a[4] + 2.0).abs() < 1e-9);
    }

    #[test]
    fn img_bytes_roundtrip() {
        let b = ImgBytes::new(vec![1, 2, 3, 250]);
        let s = serde_json::to_string(&b).unwrap();
        let back: ImgBytes = serde_json::from_str(&s).unwrap();
        assert_eq!(b, back);
        assert_eq!(*back.bytes, vec![1, 2, 3, 250]);
    }

    #[test]
    fn detects_a_frame_in_a_page() {
        let mut img = image::RgbaImage::from_pixel(400, 600, image::Rgba([255, 255, 255, 255]));
        // en-tête (traits courts) puis cadre de 40..360 x 250..500
        for x in 30..370 {
            img.put_pixel(x, 40, image::Rgba([0, 0, 0, 255]));
        }
        for y in 250..=500 {
            img.put_pixel(40, y, image::Rgba([0, 0, 0, 255]));
            img.put_pixel(360, y, image::Rgba([0, 0, 0, 255]));
        }
        for x in 40..=360 {
            img.put_pixel(x, 250, image::Rgba([0, 0, 0, 255]));
            img.put_pixel(x, 500, image::Rgba([0, 0, 0, 255]));
        }
        let c = detect_frame(&img).unwrap();
        assert!((c[0] * 400.0 - 42.0).abs() < 3.0 && (c[1] * 600.0 - 252.0).abs() < 3.0, "{c:?}");
        assert!((c[2] * 400.0 - 358.0).abs() < 3.0 && (c[3] * 600.0 - 498.0).abs() < 3.0, "{c:?}");
    }

    #[test]
    fn flood_fill_closed_region() {
        // carré noir de 40 px avec un trou de 1 px dans le trait, sur fond blanc
        let mut im = image::RgbaImage::from_pixel(100, 100, image::Rgba([255, 255, 255, 255]));
        for i in 20..=60 {
            for (x, y) in [(i, 20), (i, 60), (20, i), (60, i)] {
                im.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            }
        }
        im.put_pixel(40, 20, image::Rgba([255, 255, 255, 255]));
        let img = BaseImage { data: ImgBytes::new(encode_png(&im).unwrap()), w: 100, h: 100, crop: [0.0, 0.0, 1.0, 1.0], ..Default::default() };
        // sans refermer : la fuite remplit tout ; avec gap = 1 : seulement le carré
        let open = region_at(&img, 40.0, 40.0, 0).unwrap();
        assert!(ring_area(&open[0]).abs() > 9000.0);
        let closed = region_at(&img, 40.0, 40.0, 1).unwrap();
        let a = ring_area(&closed[0]).abs();
        assert!(a > 1500.0 && a < 2000.0, "aire {a}");
        // clic sur le trait : départ au pixel clair voisin
        assert!(region_at(&img, 20.0, 40.0, 1).is_some());
    }
}
