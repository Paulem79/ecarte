//! Construction de la « liste d'affichage » (primitives en pixels de page).
//! Une seule source de vérité : l'écran (egui), le SVG, le PNG et le JPG en dérivent.
use crate::doc::*;
use crate::geo::*;
use crate::world::{Capital, Data, Poly, Ring};

pub type P = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub color: Rgba,
    pub width: f32,
    pub dashed: bool,
}

#[derive(Clone, Debug)]
pub enum Prim {
    /// `rings` : contours (le 1er extérieur, les autres trous, règle pair-impair si rempli).
    Path { rings: Vec<Vec<P>>, closed: bool, fill: Option<Rgba>, stroke: Option<Stroke> },
    Circle { c: P, r: f32, fill: Option<Rgba>, stroke: Option<Stroke> },
    /// `pos` = point d'ancrage ; centré verticalement sur `pos.y`.
    Text { pos: P, text: String, size: f32, color: Rgba, align: HAlign, rot: f32, bold: bool, italic: bool, halo: Option<Rgba> },
    /// Fond importé : maillage texturé (`verts` en pixels de page, `uvs` en 0..1 de l'image entière).
    Image(crate::basemap::ImagePrim),
    ClipBegin([f32; 4]),
    ClipEnd,
}

// ---------------------------------------------------------------- Vue

pub struct View {
    pub params: Params,
    pub proj: Proj,
    pub scale: f64,
    cx: f64,
    cy: f64,
    pub frame: [f32; 4],
}

impl View {
    pub fn new(doc: &Document) -> View {
        let m = &doc.map;
        let lat0 = if m.proj.is_polar() {
            if m.center_lat >= 0.0 { 90.0 } else { -90.0 }
        } else {
            m.center_lat
        };
        let params = Params { proj: m.proj, lon0: m.center_lon, lat0, std1: m.std1, std2: m.std2 };
        let proj = Proj::new(params);
        // `params.lat0` est la latitude réellement utilisée par la projection
        // (ramenée à ±90° en polaire) : le centre du disque reste le pôle.
        let (cx, cy) = match m.proj.home_xy() {
            Some(h) => h,
            None => proj.forward(m.center_lon, params.lat0, true).unwrap_or((0.0, 0.0)),
        };
        let (cx, cy) = (cx + m.pan[0], cy + m.pan[1]);
        let (ew, eh) = m.proj.fit_extent();
        let fr = doc.frame_rect();
        let base = (fr[2] as f64 / ew).min(fr[3] as f64 / eh) * 0.98;
        View { params, proj, scale: base * m.zoom.max(0.01), cx, cy, frame: fr }
    }

    pub fn xy_to_page(&self, x: f64, y: f64) -> P {
        let f = self.frame;
        [
            (f[0] as f64 + f[2] as f64 / 2.0 + (x - self.cx) * self.scale) as f32,
            (f[1] as f64 + f[3] as f64 / 2.0 - (y - self.cy) * self.scale) as f32,
        ]
    }

    pub fn page_to_xy(&self, p: P) -> (f64, f64) {
        let f = self.frame;
        (
            self.cx + (p[0] as f64 - f[0] as f64 - f[2] as f64 / 2.0) / self.scale,
            self.cy - (p[1] as f64 - f[1] as f64 - f[3] as f64 / 2.0) / self.scale,
        )
    }

    pub fn project(&self, lon: f64, lat: f64, clamp: bool) -> Option<P> {
        let (x, y) = self.proj.forward(lon, lat, clamp)?;
        let p = self.xy_to_page(x, y);
        if p[0].is_finite() && p[1].is_finite() { Some(p) } else { None }
    }

    /// Projette des coordonnées du repère de découpage (voir `Proj::to_frame`).
    fn project_frame(&self, lon: f64, lat: f64, clamp: bool) -> Option<P> {
        let (x, y) = self.proj.forward_frame(lon, lat, clamp)?;
        let p = self.xy_to_page(x, y);
        if p[0].is_finite() && p[1].is_finite() { Some(p) } else { None }
    }

    /// Longitude centrale (dans le repère de découpage) de la bande [-180°, +180°] lorsque
    /// le monde est coupé le long d'un méridien ; `None` pour les vues sans coupure.
    fn band(&self) -> Option<f64> {
        if self.params.proj.is_banded() {
            Some(self.params.lon0)
        } else if self.params.proj.is_oblique() {
            Some(0.0)
        } else {
            None
        }
    }

    /// Vrai si le segment géographique a→b franchit la coupure d'une projection oblique.
    fn crosses_cut(&self, a: (f64, f64), b: (f64, f64)) -> bool {
        if !self.params.proj.is_oblique() {
            return false;
        }
        let (fa, fb) = (self.proj.to_frame(a.0, a.1), self.proj.to_frame(b.0, b.1));
        (fa.0 - fb.0).abs() > 180.0
    }

    pub fn unproject(&self, p: P) -> Option<(f64, f64)> {
        let (x, y) = self.page_to_xy(p);
        self.proj.inverse(x, y)
    }

    pub fn km_per_px(&self) -> Option<f64> {
        let c = [self.frame[0] + self.frame[2] / 2.0, self.frame[1] + self.frame[3] / 2.0];
        let a = self.unproject(c)?;
        let b = self.unproject([c[0] + 100.0, c[1]])?;
        let d = haversine_km(a, b) / 100.0;
        if d.is_finite() && d > 0.0 { Some(d) } else { None }
    }

    pub fn pos_to_page(&self, pos: &Pos) -> Option<P> {
        match *pos {
            Pos::Page { x, y } => Some([x, y]),
            Pos::Geo { lon, lat } => self.project(lon, lat, false),
        }
    }

    /// Position issue d'un clic : géographique si possible, sinon page.
    pub fn pos_from_page(&self, p: P) -> Pos {
        let f = self.frame;
        let inside = p[0] >= f[0] && p[0] <= f[0] + f[2] && p[1] >= f[1] && p[1] <= f[1] + f[3];
        if inside {
            if let Some((lon, lat)) = self.unproject(p) {
                return Pos::Geo { lon, lat };
            }
        }
        Pos::Page { x: p[0], y: p[1] }
    }
}

// ---------------------------------------------------------------- Utilitaires

fn rect_ring(r: [f32; 4]) -> Vec<P> {
    vec![[r[0], r[1]], [r[0] + r[2], r[1]], [r[0] + r[2], r[1] + r[3]], [r[0], r[1] + r[3]]]
}

fn rect_prim(r: [f32; 4], fill: Option<Rgba>, stroke: Option<Stroke>) -> Prim {
    Prim::Path { rings: vec![rect_ring(r)], closed: true, fill, stroke }
}

fn text(pos: P, t: &str, size: f32, color: Rgba, align: HAlign) -> Prim {
    Prim::Text { pos, text: t.to_string(), size, color, align, rot: 0.0, bold: false, italic: false, halo: None }
}

pub fn text_width(t: &str, size: f32) -> f32 {
    t.chars().count() as f32 * size * 0.56
}

fn decimate(pts: Vec<P>, min_d: f32) -> Vec<P> {
    let mut out: Vec<P> = Vec::with_capacity(pts.len());
    for p in pts {
        match out.last() {
            Some(l) if (l[0] - p[0]).abs() < min_d && (l[1] - p[1]).abs() < min_d => {}
            _ => out.push(p),
        }
    }
    out
}

fn bbox(pts: &[P]) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for p in pts {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    b
}

fn bbox_hits_rect(b: [f32; 4], r: [f32; 4], pad: f32) -> bool {
    !(b[2] < r[0] - pad || b[0] > r[0] + r[2] + pad || b[3] < r[1] - pad || b[1] > r[1] + r[3] + pad)
}

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 { format!("{}", v.round() as i64) } else { format!("{:.1}", v) }
}

fn fmt_lat(v: f64) -> String {
    if v.abs() < 1e-9 { "0°".into() } else { format!("{}° {}", fmt_num(v.abs()), if v > 0.0 { "N" } else { "S" }) }
}

fn fmt_lon(v: f64) -> String {
    let v = wrap_lon(v);
    if v.abs() < 1e-9 || (v.abs() - 180.0).abs() < 1e-9 {
        format!("{}°", fmt_num(v.abs()))
    } else {
        format!("{}° {}", fmt_num(v.abs()), if v > 0.0 { "E" } else { "O" })
    }
}

fn nice(v: f64) -> f64 {
    let e = 10f64.powf(v.log10().floor());
    let m = v / e;
    let n = if m < 1.5 { 1.0 } else if m < 3.5 { 2.0 } else if m < 7.5 { 5.0 } else { 10.0 };
    n * e
}

// ---------------------------------------------------------------- Anneaux géographiques

fn unwrap_ring(ring: &[(f64, f64)], lon0: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity(ring.len());
    let mut shift = 0.0;
    let mut prev: Option<f64> = None;
    for p in ring {
        let raw = p.0;
        let lon = match prev {
            None => {
                let base = lon0 + wrap_lon(raw - lon0);
                shift = base - raw;
                base
            }
            Some(pl) => {
                let mut l = raw + shift;
                while l - pl > 180.0 {
                    l -= 360.0;
                    shift -= 360.0;
                }
                while l - pl < -180.0 {
                    l += 360.0;
                    shift += 360.0;
                }
                l
            }
        };
        prev = Some(lon);
        out.push((lon, p.1));
    }
    out
}

fn ring_f64(r: &Ring) -> Vec<(f64, f64)> {
    r.iter().map(|p| (p[0] as f64, p[1] as f64)).collect()
}

/// Ajoute des sommets intermédiaires aux arêtes plus longues que `step` degrés, pour que
/// les arêtes rectilignes en lon/lat (frontières le long d'un parallèle…) se courbent
/// correctement dans les projections où elles ne sont pas droites.
fn densify(pts: &[(f64, f64)], step: f64, closed: bool) -> Vec<(f64, f64)> {
    let n = pts.len();
    if n < 2 {
        return pts.to_vec();
    }
    let segs = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(n + 8);
    for i in 0..segs {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        out.push(a);
        let d = (b.0 - a.0).abs().max((b.1 - a.1).abs());
        // Une arête de plus de 180° en longitude est la fermeture d'un anneau qui fait le
        // tour du pôle (Antarctique) : ses extrémités sont le même point, on ne l'étire pas.
        if d > step && (b.0 - a.0).abs() <= 180.0 {
            let k = (d / step).ceil() as usize;
            for j in 1..k {
                let t = j as f64 / k as f64;
                out.push((a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1)));
            }
        }
    }
    if !closed {
        out.push(pts[n - 1]);
    }
    out
}

/// Anneau géographique -> repère de découpage, longitudes continues autour de la bande.
fn frame_pts(view: &View, pts: &[(f64, f64)], closed: bool) -> Vec<(f64, f64)> {
    let lon0 = view.params.lon0;
    let geo = unwrap_ring(pts, lon0);
    let geo = if view.params.proj == Projection::Equirectangular { geo } else { densify(&geo, 2.0, closed) };
    if view.params.proj.is_oblique() {
        let f: Vec<(f64, f64)> = geo.iter().map(|&(lo, la)| view.proj.to_frame(lo, la)).collect();
        unwrap_ring(&f, 0.0)
    } else {
        geo
    }
}

fn clip_side(inp: &[(f64, f64)], edge: f64, keep_ge: bool) -> Vec<(f64, f64)> {
    let inside = |p: &(f64, f64)| if keep_ge { p.0 >= edge } else { p.0 <= edge };
    let n = inp.len();
    let mut out = Vec::with_capacity(n + 4);
    for i in 0..n {
        let a = inp[i];
        let b = inp[(i + 1) % n];
        let (ia, ib) = (inside(&a), inside(&b));
        if ia {
            out.push(a);
        }
        if ia != ib {
            let t = (edge - a.0) / (b.0 - a.0);
            out.push((edge, a.1 + t * (b.1 - a.1)));
        }
    }
    out
}

fn clip_band(r: &[(f64, f64)], lo: f64, hi: f64) -> Vec<(f64, f64)> {
    let a = clip_side(r, lo, true);
    if a.is_empty() { a } else { clip_side(&a, hi, false) }
}

/// Découpe un anneau projeté par un disque (Sutherland–Hodgman circulaire).
///
/// En projection stéréographique (antipode à l'infini) ou conique conforme
/// (pôle singulier), un pays qui enveloppe le point singulier verrait ses
/// sommets projetés très loin et son remplissage recouvrir toute la carte. On
/// découpe donc le contour au disque de rayon `CONFORMAL_CLIP_RADIUS` avant de
/// le remplir, en suivant l'arc du limbe entre deux crossings pour ne pas
/// laisser de corde traverser le cadre.
fn clip_to_disk(ring: &[P], center: P, r: f64, center_in_geo: bool) -> Vec<P> {
    let n = ring.len();
    if n < 3 {
        return Vec::new();
    }
    let inside = |p: P| {
        let dx = p[0] as f64 - center[0] as f64;
        let dy = p[1] as f64 - center[1] as f64;
        dx * dx + dy * dy <= r * r
    };
    let mut out: Vec<P> = Vec::with_capacity(n + 8);
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        let (ia, ib) = (inside(a), inside(b));
        if ia {
            out.push(a);
        }
        if ia != ib {
            let (ax, ay) = (a[0] as f64 - center[0] as f64, a[1] as f64 - center[1] as f64);
            let (dx, dy) = (b[0] as f64 - a[0] as f64, b[1] as f64 - a[1] as f64);
            let qa = dx * dx + dy * dy;
            let qb = 2.0 * (ax * dx + ay * dy);
            let qc = ax * ax + ay * ay - r * r;
            let disc = qb * qb - 4.0 * qa * qc;
            if qa > 0.0 && disc >= 0.0 {
                let s = disc.sqrt();
                let t1 = (-qb - s) / (2.0 * qa);
                let t2 = (-qb + s) / (2.0 * qa);
                let t = if (0.0..=1.0).contains(&t1) { t1 } else { t2 };
                if (0.0..=1.0).contains(&t) {
                    out.push([(a[0] as f64 + t * dx) as f32, (a[1] as f64 + t * dy) as f32]);
                }
            }
        }
    }
    if out.len() < 3 {
        return Vec::new();
    }
    // Relie les points situés sur le limbe par un arc (et non une corde).
    let build = || {
        let az = |p: P| (p[0] as f64 - center[0] as f64).atan2(center[1] as f64 - p[1] as f64);
        let on_limb = |p: P| {
            let dx = p[0] as f64 - center[0] as f64;
            let dy = p[1] as f64 - center[1] as f64;
            (dx * dx + dy * dy - r * r).abs() < 1e-3 * r * r
        };
        let mut arc: Vec<P> = Vec::with_capacity(out.len() + 16);
        let n = out.len();
        for i in 0..n {
            let (a, b) = (out[i], out[(i + 1) % n]);
            arc.push(a);
            if on_limb(a) && on_limb(b) {
                let (aa, bb) = (az(a), az(b));
                let mut d = bb - aa;
                while d > std::f64::consts::PI { d -= 2.0 * std::f64::consts::PI; }
                while d < -std::f64::consts::PI { d += 2.0 * std::f64::consts::PI; }
                let steps = (d.abs() * r as f64 / 6.0).ceil() as usize;
                for k in 1..steps {
                    let t = aa + d * (k as f64 / steps as f64);
                    arc.push([
                        (center[0] as f64 + r * t.sin()) as f32,
                        (center[1] as f64 - r * t.cos()) as f32,
                    ]);
                }
            }
        }
        arc
    };
    // Un contour projeté qui « avale » le centre alors que le pays ne contient
    // pas géographiquement ce centre est un artefact de la singularité : son
    // remplissage recouvrirait la carte. On l'abandonne.
    let clipped = build();
    if point_in_poly(center, &clipped) != center_in_geo {
        return Vec::new();
    }
    decimate(clipped, 0.35)
}

fn project_ring(view: &View, r: &[(f64, f64)], center_in_geo: bool) -> Vec<P> {
    let pts: Vec<P> = r.iter().filter_map(|&(lo, la)| view.project_frame(lo, la, true)).collect();
    let singular = matches!(view.params.proj, Projection::Stereographic | Projection::LambertConic);
    let pts = if singular {
        let center = view.xy_to_page(0.0, 0.0);
        clip_to_disk(&pts, center, CONFORMAL_CLIP_RADIUS * view.scale, center_in_geo)
    } else if let Some(r) = limb_radius(view.params.proj) {
        follow_limb(pts, view.xy_to_page(0.0, 0.0), r * view.scale)
    } else {
        pts
    };
    decimate(pts, 0.35)
}

/// Rayon (unités projetées) du bord des projections en disque.
fn limb_radius(p: Projection) -> Option<f64> {
    match p {
        Projection::Orthographic => Some(1.0),
        Projection::AzimuthalEqualArea => Some(2.0),
        Projection::Polar => Some(std::f64::consts::PI),
        _ => None,
    }
}

/// Près du bord d'un disque (face cachée ramenée sur le limbe, antipode étiré en cercle),
/// deux sommets voisins peuvent être très éloignés : on les relie par l'arc du bord plutôt
/// que par une corde qui traverserait la carte.
fn follow_limb(pts: Vec<P>, c: P, r: f64) -> Vec<P> {
    let n = pts.len();
    if n < 2 {
        return pts;
    }
    let polar = |p: P| {
        let (dx, dy) = (p[0] as f64 - c[0] as f64, p[1] as f64 - c[1] as f64);
        (dx.hypot(dy), dy.atan2(dx))
    };
    let mut out = Vec::with_capacity(n + 16);
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        out.push(a);
        let ((ra, ta), (rb, tb)) = (polar(a), polar(b));
        if ra < 0.9 * r || rb < 0.9 * r {
            continue;
        }
        let mut d = tb - ta;
        while d > std::f64::consts::PI {
            d -= std::f64::consts::TAU;
        }
        while d < -std::f64::consts::PI {
            d += std::f64::consts::TAU;
        }
        let steps = (d.abs() / 0.05).ceil() as usize;
        for k in 1..steps {
            let t = k as f64 / steps as f64;
            let (rr, th) = (ra + (rb - ra) * t, ta + d * t);
            out.push([(c[0] as f64 + rr * th.cos()) as f32, (c[1] as f64 + rr * th.sin()) as f32]);
        }
    }
    out
}

fn poly_prims(view: &View, poly: &Poly, fill: Option<Rgba>, stroke: Option<Stroke>, out: &mut Vec<Prim>) {
    if poly.rings.is_empty() {
        return;
    }
    let proj = view.params.proj;
    let (lon0, lat0) = (view.params.lon0, view.params.lat0.clamp(-89.999, 89.999));
    // Le centre de projection est-il géographiquement dans ce pays ? Sert à
    // rejeter les contours projetés qui l'envelopperaient à tort près d'un
    // point singulier (antipode stéréographique, pôle conique).
    // Légers décalages : un test pile sur ±180° (couture des données) est ambigu.
    let off_seam = |l: f64| wrap_lon(l + 1e-3).clamp(-179.99, 179.99);
    let center_in_geo = crate::world::poly_contains(poly, off_seam(lon0), lat0);
    if proj == Projection::Orthographic
        && !center_in_geo
        && !poly.rings[0].iter().any(|p| view.proj.forward(p[0] as f64, p[1] as f64, false).is_some())
    {
        return; // entièrement sur la face cachée du globe
    }
    if fill.is_some() {
        // Un pays qui contient l'antipode du centre (azimutales) enveloppe tout le bord du
        // disque : son contour projeté entoure le reste du monde. On remplit alors le disque
        // privé de ce contour (règle pair-impair), soit exactement la partie du pays visible.
        let antipode = matches!(proj, Projection::Orthographic | Projection::AzimuthalEqualArea | Projection::Polar)
            && !center_in_geo
            && crate::world::poly_contains(poly, off_seam(lon0 + 180.0), -lat0);
        let band = view.band();
        let frings: Vec<Vec<(f64, f64)>> = poly.rings.iter().map(|r| frame_pts(view, &ring_f64(r), true)).collect();
        let shifts: &[f64] = if band.is_some() { &[-360.0, 0.0, 360.0] } else { &[0.0] };
        for &s in shifts {
            let mut rings: Vec<Vec<P>> = Vec::new();
            for (i, r) in frings.iter().enumerate() {
                let shifted: Vec<(f64, f64)> = r.iter().map(|p| (p.0 + s, p.1)).collect();
                let ring = match band {
                    Some(b) => {
                        let (lo, hi) = (b - 180.0, b + 180.0);
                        let mn = shifted.iter().fold(f64::MAX, |a, p| a.min(p.0));
                        let mx = shifted.iter().fold(f64::MIN, |a, p| a.max(p.0));
                        if mx < lo || mn > hi { Vec::new() } else { clip_band(&shifted, lo, hi) }
                    }
                    None => shifted,
                };
                let pts = if ring.len() >= 3 { project_ring(view, &ring, center_in_geo) } else { Vec::new() };
                if pts.len() < 3 {
                    if i == 0 {
                        break;
                    }
                    continue;
                }
                if i == 0 && !antipode && !bbox_hits_rect(bbox(&pts), view.frame, 40.0) {
                    break;
                }
                rings.push(pts);
            }
            if !rings.is_empty() {
                if antipode {
                    match sphere_outline(view) {
                        Some(limb) => rings.insert(0, limb),
                        None => continue,
                    }
                }
                out.push(Prim::Path { rings, closed: true, fill, stroke: None });
            }
        }
    }
    if let Some(st) = stroke {
        let mut runs = Vec::new();
        for r in &poly.rings {
            outline_runs(view, r, true, &mut runs);
        }
        if !runs.is_empty() {
            out.push(Prim::Path { rings: runs, closed: false, fill: None, stroke: Some(st) });
        }
    }
}

/// Arête artificielle des données : arête rejoignant un pôle (bas de l'Antarctique) ou
/// arête le long de l'antiméridien (pays découpés à ±180°). Jamais tracée en contour.
fn artificial_edge(a: [f32; 2], b: [f32; 2]) -> bool {
    a[1].abs() >= 89.99 || b[1].abs() >= 89.99 || (a[0].abs() >= 179.99 && b[0].abs() >= 179.99 && a[0].signum() == b[0].signum())
}

/// Contour (fermé) ou ligne (ouverte) -> tronçons tracés, sans arête artificielle, coupés
/// proprement à la bande et interrompus sur la face cachée du globe.
fn outline_runs(view: &View, r: &Ring, closed: bool, out: &mut Vec<Vec<P>>) {
    let n = r.len();
    if n < 2 {
        return;
    }
    // Pour un anneau, on démarre juste après une arête artificielle (s'il y en a) afin que
    // les morceaux ne soient pas coupés arbitrairement au premier sommet.
    let start = if closed { (0..n).find(|&i| artificial_edge(r[i], r[(i + 1) % n])).map(|i| (i + 1) % n).unwrap_or(0) } else { 0 };
    let count = if closed { n + 1 } else { n };
    let mut piece: Vec<(f64, f64)> = Vec::new();
    for k in 0..count {
        let p = r[(start + k) % n];
        if let Some(&(lo, la)) = piece.last() {
            if artificial_edge([lo as f32, la as f32], p) {
                polyline_runs(view, &std::mem::take(&mut piece), out);
            }
        }
        if p[1].abs() < 89.99 {
            piece.push((p[0] as f64, p[1] as f64));
        }
    }
    polyline_runs(view, &piece, out);
}

/// Ligne géographique ouverte -> tronçons projetés (copies ±360° pour les vues en bande).
fn polyline_runs(view: &View, pts: &[(f64, f64)], out: &mut Vec<Vec<P>>) {
    if pts.len() < 2 {
        return;
    }
    let band = view.band();
    let f = frame_pts(view, pts, false);
    let shifts: &[f64] = if band.is_some() { &[-360.0, 0.0, 360.0] } else { &[0.0] };
    let push = |cur: &mut Vec<P>, out: &mut Vec<Vec<P>>| {
        let r = decimate(std::mem::take(cur), 0.35);
        if r.len() >= 2 && bbox_hits_rect(bbox(&r), view.frame, 40.0) {
            out.push(r);
        }
    };
    // Saut maximal entre deux sommets voisins (≤ 2° après densification) : au-delà, la
    // ligne traverse une singularité (antipode, pôle conique) et ne doit pas être reliée.
    let max_jump = (view.scale * 0.8) as f32;
    let jump = |cur: &Vec<P>, q: P| cur.last().is_some_and(|l| (l[0] - q[0]).hypot(l[1] - q[1]) > max_jump);
    for &s in shifts {
        let (lo, hi) = band.map(|b| (b - 180.0, b + 180.0)).unwrap_or((f64::MIN, f64::MAX));
        if band.is_some() {
            let mn = f.iter().fold(f64::MAX, |a, p| a.min(p.0 + s));
            let mx = f.iter().fold(f64::MIN, |a, p| a.max(p.0 + s));
            if mx < lo || mn > hi {
                continue;
            }
        }
        let mut cur: Vec<P> = Vec::new();
        let mut prev: Option<(f64, f64, bool)> = None;
        for &(l, p) in &f {
            let l = l + s;
            let inside = l >= lo && l <= hi;
            if let Some((pl, pp, pin)) = prev {
                if pin != inside {
                    // franchissement du bord de la bande : point exact sur le bord
                    let edge = if l > hi || pl > hi { hi } else { lo };
                    let t = if (l - pl).abs() > 1e-12 { (edge - pl) / (l - pl) } else { 0.0 };
                    if let Some(q) = view.project_frame(edge, pp + t * (p - pp), false) {
                        cur.push(q);
                    }
                    if pin {
                        push(&mut cur, out);
                    }
                }
            }
            if inside {
                match view.project_frame(l, p, false) {
                    Some(q) => {
                        if jump(&cur, q) {
                            push(&mut cur, out);
                        }
                        cur.push(q)
                    }
                    None => push(&mut cur, out),
                }
            }
            prev = Some((l, p, inside));
        }
        push(&mut cur, out);
    }
}

/// Ligne ouverte (fleuve…) : copies ±360° pour les projections bornées, coupée hors de la bande.
fn line_prims(view: &View, line: &Ring, stroke: Stroke, out: &mut Vec<Prim>) {
    let mut runs = Vec::new();
    outline_runs(view, line, false, &mut runs);
    for r in runs {
        out.push(Prim::Path { rings: vec![r], closed: false, fill: None, stroke: Some(stroke) });
    }
}

// ---------------------------------------------------------------- Sphère & graticule

fn sphere_outline(view: &View) -> Option<Vec<P>> {
    let proj = view.params.proj;
    if proj.is_banded() {
        let (lo, hi) = (view.params.lon0 - 180.0, view.params.lon0 + 180.0);
        let ml = proj.max_lat();
        let mut pts = Vec::new();
        let mut lat = -ml;
        while lat < ml {
            pts.extend(view.project(lo, lat, true));
            lat += 2.0;
        }
        pts.extend(view.project(lo, ml, true));
        let mut lat = ml;
        while lat > -ml {
            pts.extend(view.project(hi, lat, true));
            lat -= 2.0;
        }
        pts.extend(view.project(hi, -ml, true));
        Some(pts)
    } else if proj.is_oblique() {
        let mut pts = Vec::with_capacity(362);
        for i in 0..=180 {
            pts.extend(view.project_frame(-180.0, -90.0 + i as f64, true));
        }
        for i in 0..=180 {
            pts.extend(view.project_frame(180.0, 90.0 - i as f64, true));
        }
        Some(pts)
    } else if proj == Projection::Orthographic
        || proj == Projection::AzimuthalEqualArea
        || proj.is_polar()
    {
        let r = if proj == Projection::Orthographic {
            1.0
        } else if proj == Projection::Polar {
            std::f64::consts::PI
        } else {
            2.0
        };
        Some(
            (0..180)
                .map(|i| {
                    let a = i as f64 * std::f64::consts::PI / 90.0;
                    view.xy_to_page(r * a.cos(), r * a.sin())
                })
                .collect(),
        )
    } else {
        None
    }
}

struct GRun {
    pts: Vec<P>,
    meridian: bool,
    value: f64,
}

fn flush(runs: &mut Vec<GRun>, cur: &mut Vec<P>, meridian: bool, value: f64, frame: [f32; 4]) {
    let pts = std::mem::take(cur);
    if pts.len() >= 2 && bbox_hits_rect(bbox(&pts), frame, 30.0) {
        runs.push(GRun { pts, meridian, value });
    }
}

fn graticule_runs(view: &View, step: f64) -> Vec<GRun> {
    let proj = view.params.proj;
    let ml = proj.max_lat();
    let lon0 = view.params.lon0;
    let step = step.clamp(1.0, 90.0);
    let (lo, hi) = (lon0 - 180.0, lon0 + 180.0);
    let mut runs = Vec::new();
    let mut cur: Vec<P> = Vec::new();

    let mut m = (lo / step).ceil() * step;
    while m <= hi + 1e-9 {
        let mut lat = -ml;
        let mut prev: Option<(f64, f64)> = None;
        loop {
            if prev.is_some_and(|q| view.crosses_cut(q, (m, lat))) {
                flush(&mut runs, &mut cur, true, m, view.frame);
            }
            prev = Some((m, lat));
            match view.project(m, lat, false) {
                Some(p) => cur.push(p),
                None => flush(&mut runs, &mut cur, true, m, view.frame),
            }
            if lat >= ml {
                break;
            }
            lat = (lat + 1.5).min(ml);
        }
        flush(&mut runs, &mut cur, true, m, view.frame);
        m += step;
    }

    let mut l = (-ml / step).ceil() * step;
    while l <= ml + 1e-9 {
        if l.abs() < 89.99 {
            let mut lon = lo;
            let mut prev: Option<(f64, f64)> = None;
            loop {
                if prev.is_some_and(|q| view.crosses_cut(q, (lon, l))) {
                    flush(&mut runs, &mut cur, false, l, view.frame);
                }
                prev = Some((lon, l));
                match view.project(lon, l, false) {
                    Some(p) => cur.push(p),
                    None => flush(&mut runs, &mut cur, false, l, view.frame),
                }
                if lon >= hi {
                    break;
                }
                lon = (lon + 2.0).min(hi);
            }
            flush(&mut runs, &mut cur, false, l, view.frame);
        }
        l += step;
    }
    runs
}

fn cross_at_x(run: &[P], x: f32) -> Vec<f32> {
    run.windows(2)
        .filter(|w| (w[0][0] - x) * (w[1][0] - x) < 0.0)
        .map(|w| w[0][1] + (x - w[0][0]) / (w[1][0] - w[0][0]) * (w[1][1] - w[0][1]))
        .collect()
}

fn cross_at_y(run: &[P], y: f32) -> Vec<f32> {
    run.windows(2)
        .filter(|w| (w[0][1] - y) * (w[1][1] - y) < 0.0)
        .map(|w| w[0][0] + (y - w[0][1]) / (w[1][1] - w[0][1]) * (w[1][0] - w[0][0]))
        .collect()
}

// ---------------------------------------------------------------- Éléments

pub enum Shape {
    Pt(P, f32),
    Poly(Vec<P>, bool),
    TextBox([f32; 4]),
}

pub fn positions(kind: &Kind) -> Vec<&Pos> {
    match kind {
        Kind::Text { pos, .. } | Kind::Point { pos, .. } => vec![pos],
        Kind::Circle { center, .. } => vec![center],
        Kind::Line { pts, .. } => pts.iter().collect(),
        Kind::Polygon { pts, holes } => pts.iter().chain(holes.iter().flatten()).collect(),
        Kind::Rect { a, b } => vec![a, b],
    }
}

pub fn positions_mut(kind: &mut Kind) -> Vec<&mut Pos> {
    match kind {
        Kind::Text { pos, .. } | Kind::Point { pos, .. } => vec![pos],
        Kind::Circle { center, .. } => vec![center],
        Kind::Line { pts, .. } => pts.iter_mut().collect(),
        Kind::Polygon { pts, holes } => pts.iter_mut().chain(holes.iter_mut().flatten()).collect(),
        Kind::Rect { a, b } => vec![a, b],
    }
}

fn has_geo(kind: &Kind) -> bool {
    positions(kind).iter().any(|p| matches!(p, Pos::Geo { .. }))
}

/// Déplace une copie de l'élément de (dx,dy) pixels de page.
pub fn moved(view: &View, item: &Item, dx: f32, dy: f32) -> Item {
    let mut it = item.clone();
    for pos in positions_mut(&mut it.kind) {
        match *pos {
            Pos::Page { x, y } => *pos = Pos::Page { x: x + dx, y: y + dy },
            Pos::Geo { lon, lat } => {
                if let Some(p) = view.project(lon, lat, false) {
                    if let Some((lo, la)) = view.unproject([p[0] + dx, p[1] + dy]) {
                        *pos = Pos::Geo { lon: lo, lat: la };
                    }
                }
            }
        }
    }
    it
}

/// Trace une ligne en segments continus.
///
/// Un segment s'arrête dès qu'un point est masqué (globe) ou que la ligne
/// franchit un bord de la bande (antiméridien) : on ne relie jamais deux
/// points éloignés à travers toute la carte. Les longitudes géographiques
/// sont déroulées pour rester continues d'un sommet à l'autre.
fn route(view: &View, pts: &[Pos], geodesic: bool) -> Vec<Vec<P>> {
    let banded = view.params.proj.is_banded();
    let lon0 = view.params.lon0;
    let (blo, bhi) = (lon0 - 180.0, lon0 + 180.0);
    let mut runs: Vec<Vec<P>> = Vec::new();
    let mut cur: Vec<P> = Vec::new();
    let mut prev: Option<(f64, f64)> = None; // (longitude déroulée, latitude)

    fn flush(cur: &mut Vec<P>, runs: &mut Vec<Vec<P>>) {
        if cur.len() >= 2 {
            runs.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    }

    fn add_geo(
        view: &View,
        banded: bool,
        blo: f64,
        bhi: f64,
        mut lo: f64,
        la: f64,
        cur: &mut Vec<P>,
        runs: &mut Vec<Vec<P>>,
        prev: &mut Option<(f64, f64)>,
    ) {
        // Après un franchissement de bord, la longitude de référence a changé
        // de ±360° : suit le même décalage pour les points suivants du tracé.
        if let Some((pl, _)) = *prev {
            lo += 360.0 * ((pl - lo) / 360.0).round();
        }
        if banded {
            // Ramène la longitude dans la bande en coupant au bord franchi.
            let mut guard = 0;
            while (lo > bhi || lo < blo) && guard < 8 {
                guard += 1;
                let right = lo > bhi;
                let edge = if right { bhi } else { blo };
                let shift = if right { -360.0 } else { 360.0 };
                let edge_la = match *prev {
                    Some((pl, pla)) if (lo - pl).abs() > 1e-12 => {
                        pla + (la - pla) * (edge - pl) / (lo - pl)
                    }
                    _ => la,
                };
                if let Some(p) = view.project(edge, edge_la, false) {
                    cur.push(p);
                }
                flush(cur, runs);
                lo += shift;
                if let Some(p) = view.project(if right { blo } else { bhi }, edge_la, false) {
                    cur.push(p);
                }
            }
        }
        if prev.is_some_and(|q| view.crosses_cut(q, (lo, la))) {
            flush(cur, runs);
        }
        if let Some(p) = view.project(lo, la, false) {
            cur.push(p);
        } else {
            flush(cur, runs);
        }
        *prev = Some((lo, la));
    }

    for (i, pos) in pts.iter().enumerate() {
        match *pos {
            Pos::Page { x, y } => {
                // Passage géo → page : nouveau tronçon ; page → page : même tronçon.
                if prev.take().is_some() {
                    flush(&mut cur, &mut runs);
                }
                cur.push([x, y]);
            }
            Pos::Geo { lon, lat } => {
                let lo = match prev {
                    Some((pl, _)) => lon + 360.0 * ((pl - lon) / 360.0).round(),
                    None => lon0 + wrap_lon(lon - lon0),
                };
                if geodesic && i > 0 {
                    if let Some((pl, pla)) = prev {
                        let gc = great_circle((pl, pla), (lo, lat), 2.0);
                        for &(gl, gla) in gc.iter().skip(1) {
                            add_geo(view, banded, blo, bhi, gl, gla, &mut cur, &mut runs, &mut prev);
                        }
                        continue;
                    }
                }
                add_geo(view, banded, blo, bhi, lo, lat, &mut cur, &mut runs, &mut prev);
            }
        }
    }
    flush(&mut cur, &mut runs);
    runs
}

fn km_circle(view: &View, lon: f64, lat: f64, km: f64) -> Vec<P> {
    let mut pts = Vec::new();
    let mut prev = lon;
    for i in 0..72 {
        let (mut lo, la) = destination(lon, lat, i as f64 * 5.0, km);
        while lo - prev > 180.0 {
            lo -= 360.0;
        }
        while lo - prev < -180.0 {
            lo += 360.0;
        }
        prev = lo;
        pts.extend(view.project(lo, la, true));
    }
    pts
}

pub fn item_shape(view: &View, item: &Item) -> Option<Shape> {
    Some(match &item.kind {
        Kind::Text { pos, text, size, align, .. } => {
            let p = view.pos_to_page(pos)?;
            let w = text.lines().map(|l| text_width(l, *size)).fold(0.0, f32::max);
            let h = *size * text.lines().count().max(1) as f32;
            let x = match align {
                HAlign::Left => p[0],
                HAlign::Center => p[0] - w / 2.0,
                HAlign::Right => p[0] - w,
            };
            Shape::TextBox([x, p[1] - h / 2.0, w, h])
        }
        Kind::Point { pos, radius, .. } => Shape::Pt(view.pos_to_page(pos)?, *radius),
        Kind::Circle { center, radius, unit } => match (unit, center) {
            (RadiusUnit::Km, Pos::Geo { lon, lat }) => Shape::Poly(km_circle(view, *lon, *lat, *radius as f64), true),
            _ => Shape::Pt(view.pos_to_page(center)?, *radius),
        },
        Kind::Line { .. } => Shape::Poly(line_runs(view, item).into_iter().flatten().collect(), false),
        Kind::Rect { a, b } => {
            let (a, b) = (view.pos_to_page(a)?, view.pos_to_page(b)?);
            Shape::Poly(vec![a, [b[0], a[1]], b, [a[0], b[1]]], true)
        }
        Kind::Polygon { pts, .. } => Shape::Poly(route(view, pts, false).into_iter().flatten().collect(), true),
    })
}

fn dist_seg(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 < 1e-9 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) };
    ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
}

fn point_in_poly(p: P, pts: &[P]) -> bool {
    let n = pts.len();
    let mut inside = false;
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        if (pts[i][1] > p[1]) != (pts[j][1] > p[1])
            && p[0] < (pts[j][0] - pts[i][0]) * (p[1] - pts[i][1]) / (pts[j][1] - pts[i][1]) + pts[i][0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn hit(shape: &Shape, p: P, tol: f32, filled: bool) -> bool {
    match shape {
        Shape::Pt(c, r) => ((c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2)).sqrt() <= r + tol,
        Shape::TextBox(b) => p[0] >= b[0] - tol && p[0] <= b[0] + b[2] + tol && p[1] >= b[1] - tol && p[1] <= b[1] + b[3] + tol,
        Shape::Poly(pts, closed) => {
            if *closed && filled && point_in_poly(p, pts) {
                return true;
            }
            let n = pts.len();
            let segs = if *closed { n } else { n.saturating_sub(1) };
            (0..segs).any(|i| dist_seg(p, pts[i], pts[(i + 1) % n]) <= tol)
        }
    }
}

pub fn shape_bounds(s: &Shape) -> [f32; 4] {
    match s {
        Shape::Pt(c, r) => [c[0] - r, c[1] - r, c[0] + r, c[1] + r],
        Shape::TextBox(b) => [b[0], b[1], b[0] + b[2], b[1] + b[3]],
        Shape::Poly(p, _) => bbox(p),
    }
}

fn arrow_head(tip: P, from: P, len: f32) -> Option<(Vec<P>, P)> {
    let (dx, dy) = (tip[0] - from[0], tip[1] - from[1]);
    let l = (dx * dx + dy * dy).sqrt();
    if l < 1e-3 {
        return None;
    }
    let (ux, uy) = (dx / l, dy / l);
    let base = [tip[0] - ux * len, tip[1] - uy * len];
    let hw = len * 0.38;
    let head = vec![tip, [base[0] - uy * hw, base[1] + ux * hw], [base[0] + uy * hw, base[1] - ux * hw]];
    let shorten = (len * 0.7).min(l * 0.9);
    Some((head, [tip[0] - ux * shorten, tip[1] - uy * shorten]))
}

fn marker(shape: PointShape, c: P, r: f32) -> Vec<P> {
    match shape {
        PointShape::Square => vec![[c[0] - r, c[1] - r], [c[0] + r, c[1] - r], [c[0] + r, c[1] + r], [c[0] - r, c[1] + r]],
        PointShape::Triangle => vec![[c[0], c[1] - r * 1.15], [c[0] + r, c[1] + r * 0.8], [c[0] - r, c[1] + r * 0.8]],
        PointShape::Diamond => vec![[c[0], c[1] - r * 1.3], [c[0] + r, c[1]], [c[0], c[1] + r * 1.3], [c[0] - r, c[1]]],
        PointShape::Star => (0..10)
            .map(|i| {
                let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                let rr = if i % 2 == 0 { r * 1.3 } else { r * 0.55 };
                [c[0] + rr * a.cos(), c[1] + rr * a.sin()]
            })
            .collect(),
        _ => vec![],
    }
}

/// Marqueur ponctuel (disque, carré, triangle, losange, croix, étoile).
fn marker_prims(shape: PointShape, c: P, r: f32, fill: Option<Rgba>, stroke: Option<Stroke>, out: &mut Vec<Prim>) {
    match shape {
        PointShape::Circle => out.push(Prim::Circle { c, r, fill, stroke }),
        PointShape::Cross => {
            let s = stroke.map(|s| Stroke { width: s.width.max(1.5), ..s });
            out.push(Prim::Path { rings: vec![vec![[c[0] - r, c[1] - r], [c[0] + r, c[1] + r]]], closed: false, fill: None, stroke: s });
            out.push(Prim::Path { rings: vec![vec![[c[0] - r, c[1] + r], [c[0] + r, c[1] - r]]], closed: false, fill: None, stroke: s });
        }
        s => out.push(Prim::Path { rings: vec![marker(s, c, r)], closed: true, fill, stroke }),
    }
}

// ---------------------------------------------------------------- Motifs (hachures, points)

/// Segments de hachure (ou rangées de points) dans des contours pair-impair. Les lignes sont
/// alignées sur une grille absolue de la page : deux zones voisines de même motif se raccordent.
fn scan_spans(rings: &[Vec<P>], angle_deg: f32, step: f32, mut f: impl FnMut(f32, f32, f32)) {
    let (s, c) = angle_deg.to_radians().sin_cos();
    // d = (c, s) direction des lignes ; n = (-s, c) normale.
    let mut edges: Vec<(f32, f32, f32, f32)> = Vec::new(); // (t0, a0, t1, a1)
    let (mut tmin, mut tmax) = (f32::MAX, f32::MIN);
    for r in rings {
        let n = r.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (p, q) = (r[i], r[(i + 1) % n]);
            let (tp, tq) = (-s * p[0] + c * p[1], -s * q[0] + c * q[1]);
            if !(tp.is_finite() && tq.is_finite()) {
                continue;
            }
            edges.push((tp, c * p[0] + s * p[1], tq, c * q[0] + s * q[1]));
            tmin = tmin.min(tp.min(tq));
            tmax = tmax.max(tp.max(tq));
        }
    }
    if edges.is_empty() || step <= 0.1 || (tmax - tmin) / step > 20000.0 {
        return;
    }
    edges.sort_by(|a, b| a.0.min(a.2).total_cmp(&b.0.min(b.2)));
    let mut xs: Vec<f32> = Vec::new();
    let mut k = (tmin / step).ceil() as i64;
    while (k as f32) * step <= tmax {
        let t = k as f32 * step;
        xs.clear();
        for e in &edges {
            if e.0.min(e.2) > t {
                break;
            }
            if (e.0 > t) != (e.2 > t) {
                xs.push(e.1 + (t - e.0) / (e.2 - e.0) * (e.3 - e.1));
            }
        }
        xs.sort_by(f32::total_cmp);
        for w in xs.chunks_exact(2) {
            f(t, w[0], w[1]);
        }
        k += 1;
    }
}

fn to_page(angle_deg: f32, t: f32, a: f32) -> P {
    let (s, c) = angle_deg.to_radians().sin_cos();
    [a * c - t * s, a * s + t * c]
}

/// Primitives dessinant `pat` dans les contours `rings`, à la couleur `color`.
pub fn pattern_prims(rings: &[Vec<P>], pat: Pattern, color: Rgba, out: &mut Vec<Prim>) {
    let lines = |angle: f32, step: f32, out: &mut Vec<Prim>| {
        let mut segs: Vec<Vec<P>> = Vec::new();
        scan_spans(rings, angle, step, |t, a0, a1| segs.push(vec![to_page(angle, t, a0), to_page(angle, t, a1)]));
        if !segs.is_empty() {
            out.push(Prim::Path { rings: segs, closed: false, fill: None, stroke: Some(Stroke { color, width: 1.3, dashed: false }) });
        }
    };
    let dots = |step: f32, r: f32, out: &mut Vec<Prim>| {
        scan_spans(rings, 0.0, step, |t, a0, a1| {
            let off = if ((t / step).round() as i64).rem_euclid(2) == 1 { step / 2.0 } else { 0.0 };
            let mut j = ((a0 - off) / step).ceil();
            while j * step + off <= a1 {
                out.push(Prim::Circle { c: [j * step + off, t], r, fill: Some(color), stroke: None });
                j += 1.0;
            }
        });
    };
    match pat {
        Pattern::Solid => out.push(Prim::Path { rings: rings.to_vec(), closed: true, fill: Some(color), stroke: None }),
        Pattern::Diag => lines(-45.0, 7.0, out),
        Pattern::DiagBack => lines(45.0, 7.0, out),
        Pattern::Cross => {
            lines(-45.0, 8.0, out);
            lines(45.0, 8.0, out);
        }
        Pattern::Horizontal => lines(0.0, 6.0, out),
        Pattern::Vertical => lines(90.0, 6.0, out),
        Pattern::Grid => {
            lines(0.0, 8.0, out);
            lines(90.0, 8.0, out);
        }
        Pattern::Dots => dots(6.0, 1.3, out),
        Pattern::DotsLarge => dots(11.0, 2.6, out),
    }
}

/// Remplace les remplissages des primitives ajoutées depuis `from` par le motif `pat`.
fn patternize(out: &mut Vec<Prim>, from: usize, pat: Pattern) {
    if pat == Pattern::Solid || from >= out.len() {
        return;
    }
    let tail = out.split_off(from);
    for p in tail {
        match p {
            Prim::Path { rings, closed: true, fill: Some(c), stroke } => {
                pattern_prims(&rings, pat, c, out);
                if stroke.is_some() {
                    out.push(Prim::Path { rings, closed: true, fill: None, stroke });
                }
            }
            Prim::Circle { c, r, fill: Some(col), stroke } => {
                let ring: Vec<P> = (0..64)
                    .map(|i| {
                        let a = i as f32 / 64.0 * std::f32::consts::TAU;
                        [c[0] + r * a.cos(), c[1] + r * a.sin()]
                    })
                    .collect();
                pattern_prims(&[ring], pat, col, out);
                if stroke.is_some() {
                    out.push(Prim::Circle { c, r, fill: None, stroke });
                }
            }
            other => out.push(other),
        }
    }
}

/// Le point de page `p` est-il dans le polygone (trous compris, pair-impair) ?
pub fn polygon_contains(view: &View, item: &Item, p: P) -> bool {
    let Kind::Polygon { pts, holes } = &item.kind else { return false };
    let mut inside = pts.is_empty() && view.unproject(p).is_some();
    for r in std::iter::once(pts).chain(holes.iter()) {
        let ring: Vec<P> = r.iter().filter_map(|q| view.pos_to_page(q)).collect();
        if point_in_poly(p, &ring) {
            inside = !inside;
        }
    }
    inside
}

fn item_prims(view: &View, it: &Item, out: &mut Vec<Prim>) {
    let from = out.len();
    item_prims_inner(view, it, out);
    if matches!(it.kind, Kind::Circle { .. } | Kind::Rect { .. } | Kind::Polygon { .. }) {
        patternize(out, from, it.pattern);
        let style = it.line_style();
        if matches!(style, LineStyle::Dotted | LineStyle::DashDot) {
            let tail = out.split_off(from);
            for p in tail {
                match p {
                    Prim::Path { rings, closed, fill, stroke: Some(st) } if st.color == it.stroke && st.width == it.width => {
                        if fill.is_some() {
                            out.push(Prim::Path { rings: rings.clone(), closed, fill, stroke: None });
                        }
                        for r in &rings {
                            styled_stroke(r, closed, style, it.stroke, it.width, out);
                        }
                    }
                    Prim::Circle { c, r, fill, stroke: Some(st) } if st.color == it.stroke && st.width == it.width => {
                        if fill.is_some() {
                            out.push(Prim::Circle { c, r, fill, stroke: None });
                        }
                        let ring: Vec<P> = (0..96)
                            .map(|i| {
                                let a = i as f32 / 96.0 * std::f32::consts::TAU;
                                [c[0] + r * a.cos(), c[1] + r * a.sin()]
                            })
                            .collect();
                        styled_stroke(&ring, true, style, it.stroke, it.width, out);
                    }
                    other => out.push(other),
                }
            }
        }
    }
}

/// Tracé d'une ligne en pixels de page : lissé (courbe passant par les points) ou routé.
pub fn line_runs(view: &View, it: &Item) -> Vec<Vec<P>> {
    let Kind::Line { pts, geodesic, .. } = &it.kind else { return vec![] };
    if it.smooth && pts.len() >= 3 {
        if let Some(c) = pts.iter().map(|p| view.pos_to_page(p)).collect::<Option<Vec<P>>>() {
            return vec![catmull_rom(&c, 14)];
        }
    }
    route(view, pts, *geodesic).into_iter().filter(|r| r.len() >= 2).collect()
}

/// Courbe de Catmull-Rom (centripète) passant par tous les points.
pub fn catmull_rom(c: &[P], steps: usize) -> Vec<P> {
    let n = c.len();
    if n < 3 {
        return c.to_vec();
    }
    let at = |i: isize| -> P {
        if i < 0 {
            [2.0 * c[0][0] - c[1][0], 2.0 * c[0][1] - c[1][1]]
        } else if i as usize >= n {
            [2.0 * c[n - 1][0] - c[n - 2][0], 2.0 * c[n - 1][1] - c[n - 2][1]]
        } else {
            c[i as usize]
        }
    };
    let knot = |a: P, b: P| ((b[0] - a[0]).hypot(b[1] - a[1])).sqrt().max(1e-4);
    let mut out = vec![c[0]];
    for i in 0..n - 1 {
        let (p0, p1, p2, p3) = (at(i as isize - 1), c[i], c[i + 1], at(i as isize + 2));
        let t0 = 0.0;
        let t1 = t0 + knot(p0, p1);
        let t2 = t1 + knot(p1, p2);
        let t3 = t2 + knot(p2, p3);
        for k in 1..=steps {
            let t = t1 + (t2 - t1) * k as f32 / steps as f32;
            let l = |a: P, b: P, ta: f32, tb: f32| -> P {
                let (u, v) = ((tb - t) / (tb - ta), (t - ta) / (tb - ta));
                [a[0] * u + b[0] * v, a[1] * u + b[1] * v]
            };
            let a1 = l(p0, p1, t0, t1);
            let a2 = l(p1, p2, t1, t2);
            let a3 = l(p2, p3, t2, t3);
            let b1 = l(a1, a2, t0, t2);
            let b2 = l(a2, a3, t1, t3);
            out.push(l(b1, b2, t1, t2));
        }
    }
    out
}

fn cum_len(pts: &[P]) -> Vec<f32> {
    let mut c = vec![0.0];
    for w in pts.windows(2) {
        let l = c[c.len() - 1] + (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        c.push(l);
    }
    c
}

fn point_at(pts: &[P], cum: &[f32], d: f32) -> P {
    let i = cum.partition_point(|&x| x < d).clamp(1, pts.len() - 1);
    let seg = (cum[i] - cum[i - 1]).max(1e-6);
    let t = ((d - cum[i - 1]) / seg).clamp(0.0, 1.0);
    [pts[i - 1][0] + (pts[i][0] - pts[i - 1][0]) * t, pts[i - 1][1] + (pts[i][1] - pts[i - 1][1]) * t]
}

/// Portion de la polyligne entre les abscisses curvilignes `d0` et `d1`.
fn sub_path(pts: &[P], cum: &[f32], d0: f32, d1: f32) -> Vec<P> {
    let mut v = vec![point_at(pts, cum, d0)];
    for (i, p) in pts.iter().enumerate() {
        if cum[i] > d0 && cum[i] < d1 {
            v.push(*p);
        }
    }
    v.push(point_at(pts, cum, d1));
    v
}

/// Raccourcit la polyligne de `len` à sa fin ; renvoie (nouvelle fin, direction de la pointe).
fn trim_end(run: &mut Vec<P>, len: f32) -> Option<(P, P)> {
    let cum = cum_len(run);
    let total = *cum.last()?;
    if total < 1e-3 {
        return None;
    }
    let tip = *run.last()?;
    let len = len.min(total * 0.85);
    let base = point_at(run, &cum, total - len);
    *run = sub_path(run, &cum, 0.0, total - len);
    Some((base, tip))
}

/// Trait à motif (points, tiret-point) dessiné en géométrie : identique à l'écran et à l'export.
fn styled_stroke(ring: &[P], closed: bool, style: LineStyle, color: Rgba, w: f32, out: &mut Vec<Prim>) {
    let mut pts = ring.to_vec();
    if closed && pts.len() > 2 {
        pts.push(pts[0]);
    }
    if pts.len() < 2 {
        return;
    }
    let cum = cum_len(&pts);
    let total = cum[cum.len() - 1];
    let w = w.max(0.5);
    let dot_r = (w * 0.65).max(0.9);
    match style {
        LineStyle::Dotted => {
            let step = w * 2.4 + 2.0;
            let n = ((total / step).round() as usize).max(1);
            let step = total / n as f32;
            let count = if closed { n } else { n + 1 };
            for k in 0..count {
                out.push(Prim::Circle { c: point_at(&pts, &cum, k as f32 * step), r: dot_r, fill: Some(color), stroke: None });
            }
        }
        _ => {
            let (dash, gap) = (w * 4.0 + 5.0, w * 1.6 + 2.5);
            let period = dash + 2.0 * gap;
            let mut d = 0.0;
            let mut dashes = Vec::new();
            while d < total {
                dashes.push(sub_path(&pts, &cum, d, (d + dash).min(total)));
                let dot = d + dash + gap;
                if dot < total {
                    out.push(Prim::Circle { c: point_at(&pts, &cum, dot), r: dot_r, fill: Some(color), stroke: None });
                }
                d += period;
            }
            out.push(Prim::Path { rings: dashes, closed: false, fill: None, stroke: Some(Stroke { color, width: w, dashed: false }) });
        }
    }
}

/// Flèche de flux : ruban de largeur `bw` le long de `run`, pointes larges aux extrémités demandées.
fn flow_ribbon(run: &[P], bw: f32, start: bool, end: bool) -> Option<Vec<P>> {
    let total = *cum_len(run).last()?;
    if total < 1e-3 {
        return None;
    }
    let mut hl = bw * 1.6;
    let heads = start as u8 + end as u8;
    if heads > 0 {
        hl = hl.min(total * 0.45 / heads as f32);
    }
    let hw = bw * 1.15;
    let mut r = run.to_vec();
    let mut end_head = None;
    let mut start_head = None;
    if end {
        end_head = trim_end(&mut r, hl);
    }
    if start {
        r.reverse();
        start_head = trim_end(&mut r, hl);
        r.reverse();
    }
    r.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-3);
    let n = r.len();
    if n < 2 {
        return None;
    }
    let normal = |a: P, b: P| -> P {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = dx.hypot(dy).max(1e-6);
        [-dy / l, dx / l]
    };
    let h = bw / 2.0;
    let norms: Vec<P> = (0..n).map(|i| normal(r[i.saturating_sub(1)], r[(i + 1).min(n - 1)])).collect();
    let mut poly: Vec<P> = (0..n).map(|i| [r[i][0] + norms[i][0] * h, r[i][1] + norms[i][1] * h]).collect();
    if let Some((base, tip)) = end_head {
        let m = normal(base, tip);
        poly.push([base[0] + m[0] * hw, base[1] + m[1] * hw]);
        poly.push(tip);
        poly.push([base[0] - m[0] * hw, base[1] - m[1] * hw]);
    }
    for i in (0..n).rev() {
        poly.push([r[i][0] - norms[i][0] * h, r[i][1] - norms[i][1] * h]);
    }
    if let Some((base, tip)) = start_head {
        // `trim_end` a été appliqué au tracé inversé : la normale est à retourner.
        let m = normal(tip, base);
        poly.push([base[0] - m[0] * hw, base[1] - m[1] * hw]);
        poly.push(tip);
        poly.push([base[0] + m[0] * hw, base[1] + m[1] * hw]);
    }
    Some(poly)
}

fn open_head(tip: P, base: P, w: f32) -> Vec<P> {
    let m = {
        let (dx, dy) = (tip[0] - base[0], tip[1] - base[1]);
        let l = dx.hypot(dy).max(1e-6);
        [-dy / l, dx / l]
    };
    let hw = (tip[0] - base[0]).hypot(tip[1] - base[1]) * 0.75 + w * 0.3;
    vec![[base[0] + m[0] * hw, base[1] + m[1] * hw], tip, [base[0] - m[0] * hw, base[1] - m[1] * hw]]
}

fn item_prims_inner(view: &View, it: &Item, mut out: &mut Vec<Prim>) {
    let stroke = if it.width > 0.0 && it.stroke[3] > 0 { Some(Stroke { color: it.stroke, width: it.width, dashed: it.line_style() == LineStyle::Dashed }) } else { None };
    let fill = if it.fill[3] > 0 { Some(it.fill) } else { None };
    let halo = Some([255, 255, 255, 210]);
    match &it.kind {
        Kind::Text { pos, text, size, bold, italic, rot, halo: h, align } => {
            if let Some(p) = view.pos_to_page(pos) {
                out.push(Prim::Text {
                    pos: p,
                    text: text.clone(),
                    size: *size,
                    color: it.fill,
                    align: *align,
                    rot: *rot,
                    bold: *bold,
                    italic: *italic,
                    halo: if *h { halo } else { None },
                });
            }
        }
        Kind::Point { pos, radius, shape, label, label_size } => {
            let Some(c) = view.pos_to_page(pos) else { return };
            match shape {
                PointShape::Circle => out.push(Prim::Circle { c, r: *radius, fill, stroke }),
                PointShape::Cross => {
                    let r = *radius;
                    let s = Some(Stroke { color: it.stroke, width: it.width.max(1.5), dashed: false });
                    out.push(Prim::Path { rings: vec![vec![[c[0] - r, c[1] - r], [c[0] + r, c[1] + r]]], closed: false, fill: None, stroke: s });
                    out.push(Prim::Path { rings: vec![vec![[c[0] - r, c[1] + r], [c[0] + r, c[1] - r]]], closed: false, fill: None, stroke: s });
                }
                s => out.push(Prim::Path { rings: vec![marker(*s, c, *radius)], closed: true, fill, stroke }),
            }
            if !label.is_empty() {
                out.push(Prim::Text {
                    pos: [c[0] + radius + 5.0, c[1]],
                    text: label.clone(),
                    size: *label_size,
                    color: [20, 20, 20, 255],
                    align: HAlign::Left,
                    rot: 0.0,
                    bold: false,
                    italic: false,
                    halo,
                });
            }
        }
        Kind::Circle { center, radius, unit } => match (unit, center) {
            (RadiusUnit::Km, Pos::Geo { lon, lat }) => {
                let ring = km_circle(view, *lon, *lat, *radius as f64);
                if ring.len() >= 3 {
                    out.push(Prim::Path { rings: vec![ring], closed: true, fill, stroke });
                }
            }
            _ => {
                if let Some(c) = view.pos_to_page(center) {
                    out.push(Prim::Circle { c, r: *radius, fill, stroke });
                }
            }
        },
        Kind::Line { arrow_start, arrow_end, .. } => {
            let mut runs = line_runs(view, it);
            if runs.is_empty() {
                return;
            }
            let last = runs.len() - 1;
            if it.head == ArrowHead::Flow {
                let bw = (it.width * 2.5).max(5.0);
                let body = if it.fill[3] > 0 { it.fill } else { it.stroke };
                let outline = if it.fill[3] > 0 && it.stroke[3] > 0 { Some(Stroke { color: it.stroke, width: 1.2, dashed: it.line_style() == LineStyle::Dashed }) } else { None };
                for (i, r) in runs.iter().enumerate() {
                    if let Some(poly) = flow_ribbon(r, bw, *arrow_start && i == 0, *arrow_end && i == last) {
                        out.push(Prim::Path { rings: vec![poly], closed: true, fill: Some(body), stroke: outline });
                    }
                }
                return;
            }
            let hl = (it.width * 4.5).max(12.0);
            let mut heads = Vec::new();
            let open = it.head == ArrowHead::Open;
            let trim = if open { it.width * 0.6 } else { hl * 0.7 };
            if *arrow_end {
                let tip = *runs[last].last().unwrap();
                let mut probe = runs[last].clone();
                if let Some((base, _)) = trim_end(&mut probe, hl) {
                    heads.push((tip, base));
                    trim_end(&mut runs[last], trim);
                }
            }
            if *arrow_start {
                let tip = runs[0][0];
                let mut probe: Vec<P> = runs[0].iter().rev().copied().collect();
                if let Some((base, _)) = trim_end(&mut probe, hl) {
                    heads.push((tip, base));
                    runs[0].reverse();
                    trim_end(&mut runs[0], trim);
                    runs[0].reverse();
                }
            }
            match it.line_style() {
                s @ (LineStyle::Dotted | LineStyle::DashDot) if it.width > 0.0 && it.stroke[3] > 0 => {
                    for r in &runs {
                        styled_stroke(r, false, s, it.stroke, it.width, out);
                    }
                }
                _ => out.push(Prim::Path { rings: runs, closed: false, fill: None, stroke }),
            }
            for (tip, base) in heads {
                if open {
                    out.push(Prim::Path {
                        rings: vec![open_head(tip, base, it.width)],
                        closed: false,
                        fill: None,
                        stroke: Some(Stroke { color: it.stroke, width: it.width.max(1.0), dashed: false }),
                    });
                } else if let Some((h, _)) = arrow_head(tip, base, hl) {
                    out.push(Prim::Path { rings: vec![h], closed: true, fill: Some(it.stroke), stroke: None });
                }
            }
        }
        Kind::Polygon { pts, holes } if pts.iter().chain(holes.iter().flatten()).all(|p| matches!(p, Pos::Geo { .. })) => {
            let ring = |pts: &[Pos]| -> Ring {
                pts.iter()
                    .filter_map(|p| match p {
                        Pos::Geo { lon, lat } => Some([*lon as f32, *lat as f32]),
                        _ => None,
                    })
                    .collect()
            };
            if pts.is_empty() {
                // Tout le globe sauf les trous : contour du globe + trous projetés.
                let Some(fill) = fill else { return };
                let mut tmp = Vec::new();
                for h in holes {
                    poly_prims(view, &Poly { rings: vec![ring(h)] }, Some(fill), None, &mut tmp);
                }
                let f = view.frame;
                let outline = sphere_outline(view).filter(|r| r.len() >= 3).unwrap_or_else(|| vec![[f[0], f[1]], [f[0] + f[2], f[1]], [f[0] + f[2], f[1] + f[3]], [f[0], f[1] + f[3]]]);
                let mut rings = vec![outline];
                for p in tmp {
                    if let Prim::Path { rings: r, closed: true, fill: Some(_), .. } = p {
                        rings.extend(r);
                    }
                }
                out.push(Prim::Path { rings, closed: true, fill: Some(fill), stroke: None });
                return;
            }
            let rings: Vec<Ring> = std::iter::once(ring(pts)).chain(holes.iter().map(|h| ring(h))).filter(|r| r.len() >= 3).collect();
            // Découpage propre aux bords de la bande (antiméridien), comme pour les pays.
            poly_prims(view, &Poly { rings }, fill, stroke, &mut out);
        }
        Kind::Rect { .. } | Kind::Polygon { .. } => {
            if let Some(Shape::Poly(pts, _)) = item_shape(view, it) {
                if pts.len() >= 3 {
                    out.push(Prim::Path { rings: vec![pts], closed: true, fill, stroke });
                }
            }
        }
    }
}

// ---------------------------------------------------------------- Habillage

fn corner_origin(c: Corner, f: [f32; 4], w: f32, h: f32, pad: f32) -> P {
    let x = match c {
        Corner::TopLeft | Corner::BottomLeft => f[0] + pad,
        _ => f[0] + f[2] - pad - w,
    };
    let y = match c {
        Corner::TopLeft | Corner::TopRight => f[1] + pad,
        _ => f[1] + f[3] - pad - h,
    };
    [x, y]
}

fn scale_bar(view: &View, doc: &Document, out: &mut Vec<Prim>) {
    let Some(kmpp) = view.km_per_px() else { return };
    let km = nice(140.0 * kmpp);
    let len = (km / kmpp) as f32;
    if !len.is_finite() || len < 10.0 {
        return;
    }
    let (w, h) = (len + 40.0, 40.0);
    let o = corner_origin(doc.frame.scale_corner, view.frame, w, h, 14.0);
    out.push(rect_prim([o[0], o[1], w, h], Some([255, 255, 255, 190]), None));
    let seg = len / 4.0;
    let by = o[1] + 22.0;
    let black = Some(Stroke { color: [20, 20, 20, 255], width: 1.0, dashed: false });
    for i in 0..4 {
        let fill = if i % 2 == 0 { [20, 20, 20, 255] } else { [255, 255, 255, 255] };
        out.push(rect_prim([o[0] + 20.0 + i as f32 * seg, by, seg, 8.0], Some(fill), black));
    }
    out.push(text([o[0] + 20.0, o[1] + 11.0], "0", 12.0, [20, 20, 20, 255], HAlign::Center));
    out.push(text([o[0] + 20.0 + len, o[1] + 11.0], &format!("{} km", fmt_num(km)), 12.0, [20, 20, 20, 255], HAlign::Center));
}

fn north_arrow(view: &View, doc: &Document, out: &mut Vec<Prim>) {
    let (w, h) = (44.0, 72.0);
    let o = corner_origin(doc.frame.north_corner, view.frame, w, h, 14.0);
    let cx = o[0] + w / 2.0;
    let st = Some(Stroke { color: [20, 20, 20, 255], width: 1.2, dashed: false });
    out.push(text([cx, o[1] + 9.0], "N", 18.0, [20, 20, 20, 255], HAlign::Center));
    let (tip, base_y, notch_y) = (o[1] + 22.0, o[1] + h, o[1] + h - 14.0);
    out.push(Prim::Path { rings: vec![vec![[cx, tip], [cx - 14.0, base_y], [cx, notch_y]]], closed: true, fill: Some([20, 20, 20, 255]), stroke: st });
    out.push(Prim::Path { rings: vec![vec![[cx, tip], [cx + 14.0, base_y], [cx, notch_y]]], closed: true, fill: Some([255, 255, 255, 255]), stroke: st });
}

fn legend(view: &View, doc: &Document, out: &mut Vec<Prim>) {
    let lg = &doc.legend;
    if !lg.visible || (lg.entries.is_empty() && lg.title.is_empty()) {
        return;
    }
    let s = lg.size;
    let row = s + 8.0;
    // Symboles plus longs dès qu'un trait figure dans la légende (tirets, points visibles).
    let sw = if lg.syms.iter().any(|y| matches!(y, LegendSym::Line { .. })) { s * 2.6 } else { s * 1.4 };
    let mut tw = text_width(&lg.title, s * 1.1);
    for (_, t) in &lg.entries {
        tw = tw.max(text_width(t, s) + sw + 8.0);
    }
    let rows = lg.entries.len() as f32 + if lg.title.is_empty() { 0.0 } else { 1.0 };
    let (w, h) = (tw + 24.0, rows * row + 14.0);
    let o = corner_origin(lg.corner, view.frame, w, h, 14.0);
    out.push(rect_prim(
        [o[0], o[1], w, h],
        Some([255, 255, 255, 225]),
        Some(Stroke { color: [60, 60, 60, 255], width: 1.0, dashed: false }),
    ));
    let mut y = o[1] + 7.0 + row / 2.0;
    if !lg.title.is_empty() {
        out.push(Prim::Text { pos: [o[0] + 12.0, y], text: lg.title.clone(), size: s * 1.1, color: [20, 20, 20, 255], align: HAlign::Left, rot: 0.0, bold: true, italic: false, halo: None });
        y += row;
    }
    for (i, (c, t)) in lg.entries.iter().enumerate() {
        let pat = lg.patterns.get(i).copied().unwrap_or_default();
        let r = [o[0] + 12.0, y - s / 2.0, sw, s];
        match lg.syms.get(i).copied().unwrap_or_default() {
            LegendSym::Area => {
                let from = out.len();
                out.push(rect_prim(r, Some(*c), None));
                patternize(out, from, pat);
                out.push(rect_prim(r, None, Some(Stroke { color: [60, 60, 60, 255], width: 0.8, dashed: false })));
            }
            LegendSym::Point => {
                out.push(Prim::Circle { c: [r[0] + r[2] / 2.0, y], r: s * 0.32, fill: Some(*c), stroke: Some(Stroke { color: [40, 40, 40, 255], width: 1.0, dashed: false }) });
            }
            LegendSym::Line { style, width, arrow, head } => {
                let it = Item {
                    id: 0,
                    name: String::new(),
                    visible: true,
                    stroke: *c,
                    fill: [0, 0, 0, 0],
                    width: width.min(s * 0.35),
                    dashed: false,
                    kind: Kind::Line { pts: vec![Pos::Page { x: r[0], y }, Pos::Page { x: r[0] + r[2], y }], arrow_start: false, arrow_end: arrow, geodesic: false },
                    pattern: Pattern::Solid,
                    below: false,
                    line: style,
                    head,
                    smooth: false,
                };
                item_prims(view, &it, out);
            }
        }
        out.push(text([o[0] + 12.0 + sw + 8.0, y], t, s, [20, 20, 20, 255], HAlign::Left));
        y += row;
    }
}

fn frame_prims(view: &View, doc: &Document, runs: &[GRun], out: &mut Vec<Prim>) {
    let f = view.frame;
    let fs = &doc.frame;
    let st = Some(Stroke { color: fs.color, width: fs.width, dashed: false });
    match fs.style {
        FrameStyle::None => {}
        FrameStyle::Simple => out.push(rect_prim(f, None, st)),
        FrameStyle::Double => {
            out.push(rect_prim(f, None, st));
            let g = 6.0;
            out.push(rect_prim([f[0] - g, f[1] - g, f[2] + 2.0 * g, f[3] + 2.0 * g], None, Some(Stroke { color: fs.color, width: (fs.width * 0.5).max(0.8), dashed: false })));
        }
        FrameStyle::Ticks => {
            let t = 8.0;
            let thin = Some(Stroke { color: fs.color, width: 0.8, dashed: false });
            // bornes sur chaque côté : croisements du graticule, sinon pas régulier
            let mut xs_top = vec![f[0], f[0] + f[2]];
            let mut xs_bot = xs_top.clone();
            let mut ys_l = vec![f[1], f[1] + f[3]];
            let mut ys_r = ys_l.clone();
            for r in runs {
                let (a, b, c, d) = (
                    cross_at_y(&r.pts, f[1]),
                    cross_at_y(&r.pts, f[1] + f[3]),
                    cross_at_x(&r.pts, f[0]),
                    cross_at_x(&r.pts, f[0] + f[2]),
                );
                if r.meridian {
                    xs_top.extend(a.into_iter().filter(|x| *x > f[0] && *x < f[0] + f[2]));
                    xs_bot.extend(b.into_iter().filter(|x| *x > f[0] && *x < f[0] + f[2]));
                } else {
                    ys_l.extend(c.into_iter().filter(|y| *y > f[1] && *y < f[1] + f[3]));
                    ys_r.extend(d.into_iter().filter(|y| *y > f[1] && *y < f[1] + f[3]));
                }
            }
            let mut band = |mut v: Vec<f32>, mk: &dyn Fn(f32, f32) -> [f32; 4]| {
                v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                v.dedup_by(|a, b| (*a - *b).abs() < 1.0);
                for (i, w) in v.windows(2).enumerate() {
                    let fill = if i % 2 == 0 { fs.color } else { [255, 255, 255, 255] };
                    out.push(rect_prim(mk(w[0], w[1]), Some(fill), thin));
                }
            };
            band(xs_top, &|a, b| [a, f[1] - t, b - a, t]);
            band(xs_bot, &|a, b| [a, f[1] + f[3], b - a, t]);
            band(ys_l, &|a, b| [f[0] - t, a, t, b - a]);
            band(ys_r, &|a, b| [f[0] + f[2], a, t, b - a]);
            out.push(rect_prim(f, None, st));
        }
    }
}

// ---------------------------------------------------------------- Assemblage

pub fn build(doc: &Document, data: &Data) -> Vec<Prim> {
    let world = &*data.base;
    let view = View::new(doc);
    let m = &doc.map;
    let pg = &doc.page;
    let f = view.frame;
    let mut out: Vec<Prim> = Vec::new();

    out.push(rect_prim([0.0, 0.0, pg.w, pg.h], Some(pg.bg), None));

    // titres
    let mt = pg.margins[1];
    let (ty, sy) = if doc.subtitle.visible && !doc.subtitle.text.is_empty() { (mt * 0.38, mt * 0.74) } else { (mt * 0.5, 0.0) };
    if doc.title.visible && !doc.title.text.is_empty() {
        out.push(Prim::Text { pos: [pg.w / 2.0, ty], text: doc.title.text.clone(), size: doc.title.size, color: doc.title.color, align: HAlign::Center, rot: 0.0, bold: doc.title.bold, italic: false, halo: None });
    }
    if doc.subtitle.visible && !doc.subtitle.text.is_empty() {
        out.push(Prim::Text { pos: [pg.w / 2.0, sy], text: doc.subtitle.text.clone(), size: doc.subtitle.size, color: doc.subtitle.color, align: HAlign::Center, rot: 0.0, bold: doc.subtitle.bold, italic: false, halo: None });
    }

    let g = &m.graticule;
    let need_runs = g.show || g.labels || doc.frame.style == FrameStyle::Ticks;
    let runs = if need_runs { graticule_runs(&view, g.step) } else { Vec::new() };

    out.push(Prim::ClipBegin(f));
    let image = m.image.as_ref().and_then(|img| crate::basemap::image_prim(&view, img).map(|p| (img.above, p)));
    if m.show_base {
        match sphere_outline(&view) {
            Some(ring) if ring.len() >= 3 => out.push(Prim::Path { rings: vec![ring], closed: true, fill: Some(m.ocean), stroke: None }),
            _ => out.push(rect_prim(f, Some(m.ocean), None)),
        }
    }
    if let Some((false, p)) = &image {
        out.push(Prim::Image(p.clone()));
    }
    let border = if m.border_width > 0.0 && m.show_base { Some(Stroke { color: m.border, width: m.border_width, dashed: false }) } else { None };
    for c in &world.countries {
        let colored = m.country_colors.get(&c.iso).copied();
        if !m.show_base && colored.is_none() {
            continue;
        }
        let fill = colored.or(if m.show_land { Some(m.land) } else { None });
        let pat = if colored.is_some() { m.country_patterns.get(&c.iso).copied().unwrap_or_default() } else { Pattern::Solid };
        for p in &c.polys {
            if pat != Pattern::Solid && m.show_base && m.show_land {
                // Motif posé sur la couleur des terres.
                poly_prims(&view, p, Some(m.land), None, &mut out);
            }
            let from = out.len();
            poly_prims(&view, p, fill, border, &mut out);
            patternize(&mut out, from, pat);
        }
    }
    for ls in m.layers.iter().filter(|l| l.enabled && m.show_base) {
        let Some(w) = data.layers.get(&ls.id) else { continue };
        let fill = if ls.fill[3] > 0 { Some(ls.fill) } else { None };
        let stroke = if ls.width > 0.0 { Some(Stroke { color: ls.stroke, width: ls.width, dashed: false }) } else { None };
        for c in &w.countries {
            for p in &c.polys {
                poly_prims(&view, p, fill, stroke, &mut out);
            }
            if let Some(st) = stroke {
                for l in &c.lines {
                    line_prims(&view, l, st, &mut out);
                }
            }
        }
    }
    if g.show {
        let st = Some(Stroke { color: g.color, width: g.width, dashed: g.dashed });
        for r in &runs {
            out.push(Prim::Path { rings: vec![r.pts.clone()], closed: false, fill: None, stroke: st });
        }
    }
    // Aplats posés sous le fond importé (ses traits restent par-dessus).
    for it in doc.items.iter().filter(|i| i.visible && i.below) {
        item_prims(&view, it, &mut out);
    }
    if let Some((true, p)) = image {
        out.push(Prim::Image(p));
    }
    if m.capitals.mode != CapMode::Off && !data.capitals.is_empty() {
        let cs = &m.capitals;
        let banded = view.params.proj.is_banded();
        let lon0 = view.params.lon0;
        let mut caps: Vec<&Capital> = data.capitals.iter().filter(|c| !cs.only_colored || m.country_colors.contains_key(&c.iso)).collect();
        caps.sort_by(|a, b| b.pop.partial_cmp(&a.pop).unwrap_or(std::cmp::Ordering::Equal));
        let mut pts: Vec<(P, &Capital)> = Vec::new();
        for c in caps {
            let lon = if banded { lon0 + wrap_lon(c.lon - lon0) } else { c.lon };
            if let Some(p) = view.project(lon, c.lat, false) {
                if p[0] > f[0] && p[0] < f[0] + f[2] && p[1] > f[1] && p[1] < f[1] + f[3] {
                    pts.push((p, c));
                }
            }
        }
        let r = cs.size;
        let st = Some(Stroke { color: cs.outline, width: 1.2, dashed: false });
        let mut placed: Vec<[f32; 4]> = pts.iter().map(|(p, _)| [p[0] - r - 1.0, p[1] - r - 1.0, 2.0 * r + 2.0, 2.0 * r + 2.0]).collect();
        for (p, _) in &pts {
            marker_prims(cs.shape, *p, r, Some(cs.fill), st, &mut out);
        }
        if cs.mode == CapMode::PointsAndNames {
            let ls = cs.label_size;
            for (i, (p, c)) in pts.iter().enumerate() {
                let b = [p[0] + r + 3.0, p[1] - ls * 0.6, text_width(&c.name_fr, ls), ls * 1.2];
                let hit = placed.iter().enumerate().any(|(j, o)| j != i && !(b[0] + b[2] < o[0] || o[0] + o[2] < b[0] || b[1] + b[3] < o[1] || o[1] + o[3] < b[1]));
                if hit {
                    continue;
                }
                placed.push(b);
                out.push(Prim::Text { pos: [p[0] + r + 3.0, p[1]], text: c.name_fr.clone(), size: ls, color: cs.label_color, align: HAlign::Left, rot: 0.0, bold: false, italic: false, halo: Some([255, 255, 255, 210]) });
            }
        }
    }
    if m.country_labels {
        for c in &world.countries {
            if c.area < m.country_label_min_area {
                continue;
            }
            let lon = view.params.lon0 + wrap_lon(c.label.0 - view.params.lon0);
            if let Some(p) = view.project(lon, c.label.1, false) {
                if p[0] > f[0] && p[0] < f[0] + f[2] && p[1] > f[1] && p[1] < f[1] + f[3] {
                    out.push(Prim::Text { pos: p, text: c.name_fr.clone(), size: m.country_label_size, color: [50, 45, 40, 255], align: HAlign::Center, rot: 0.0, bold: false, italic: false, halo: Some([255, 255, 255, 190]) });
                }
            }
        }
    }
    out.push(Prim::ClipEnd);

    // éléments
    for it in doc.items.iter().filter(|i| i.visible && !i.below) {
        let clip = has_geo(&it.kind);
        if clip {
            out.push(Prim::ClipBegin(f));
        }
        item_prims(&view, it, &mut out);
        if clip {
            out.push(Prim::ClipEnd);
        }
    }

    frame_prims(&view, doc, &runs, &mut out);

    // étiquettes du graticule
    if g.labels {
        let off = match doc.frame.style {
            FrameStyle::Double | FrameStyle::Ticks => 14.0,
            _ => 6.0,
        };
        let s = g.label_size;
        let [l, t, r, b] = g.sides;
        for run in &runs {
            let label = if run.meridian { fmt_lon(run.value) } else { fmt_lat(run.value) };
            let mut put = |pos: P, al: HAlign| out.push(text(pos, &label, s, g.label_color, al));
            if run.meridian {
                if t {
                    for x in cross_at_y(&run.pts, f[1]).into_iter().filter(|x| *x >= f[0] && *x <= f[0] + f[2]) {
                        put([x, f[1] - off - s * 0.5], HAlign::Center);
                    }
                }
                if b {
                    for x in cross_at_y(&run.pts, f[1] + f[3]).into_iter().filter(|x| *x >= f[0] && *x <= f[0] + f[2]) {
                        put([x, f[1] + f[3] + off + s * 0.5], HAlign::Center);
                    }
                }
            } else {
                if l {
                    for y in cross_at_x(&run.pts, f[0]).into_iter().filter(|y| *y >= f[1] && *y <= f[1] + f[3]) {
                        put([f[0] - off, y], HAlign::Right);
                    }
                }
                if r {
                    for y in cross_at_x(&run.pts, f[0] + f[2]).into_iter().filter(|y| *y >= f[1] && *y <= f[1] + f[3]) {
                        put([f[0] + f[2] + off, y], HAlign::Left);
                    }
                }
            }
        }
    }

    if doc.frame.scale_bar {
        scale_bar(&view, doc, &mut out);
    }
    if doc.frame.north_arrow {
        north_arrow(&view, doc, &mut out);
    }
    legend(&view, doc, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_for_every_projection() {
        let world = Data::embedded_only();
        for proj in Projection::ALL {
            let mut d = Document::default();
            d.map.proj = proj;
            d.map.center_lon = 170.0; // force le passage de l'antiméridien
            let prims = build(&d, &world);
            assert!(prims.len() > 100, "{proj:?}: {}", prims.len());
            for p in &prims {
                if let Prim::Path { rings, .. } = p {
                    assert!(rings.iter().flatten().all(|q| q[0].is_finite() && q[1].is_finite()));
                }
            }
        }
    }

    #[test]
    fn lines_split_at_map_edges() {
        let mut d = Document::default();
        d.map.proj = Projection::Mercator;
        d.map.center_lon = 0.0;
        let v = View::new(&d);
        let line = Item {
            id: 1,
            name: "l".into(),
            visible: true,
            stroke: [0, 0, 0, 255],
            fill: [0, 0, 0, 0],
            width: 1.0,
            dashed: false,
            pattern: Pattern::Solid,
            below: false,
            line: LineStyle::Solid,
            head: ArrowHead::Triangle,
            smooth: false,
            kind: Kind::Line {
                pts: vec![Pos::Geo { lon: 170.0, lat: 0.0 }, Pos::Geo { lon: -170.0, lat: 0.0 }],
                arrow_start: false,
                arrow_end: false,
                geodesic: false,
            },
        };
        for geodesic in [false, true] {
            let mut line = line.clone();
            if let Kind::Line { geodesic: g, .. } = &mut line.kind {
                *g = geodesic;
            }
            let mut prims = Vec::new();
            item_prims(&v, &line, &mut prims);
            let rings: Vec<_> = prims
                .iter()
                .filter_map(|p| match p {
                    Prim::Path { rings, closed: false, .. } => Some(rings.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(rings.len(), 1, "un seul tracé, en plusieurs morceaux (gc={geodesic})");
            assert_eq!(rings[0].len(), 2, "la ligne doit être coupée à l'antiméridien (gc={geodesic})");
            assert!(rings[0].iter().flatten().all(|p| p.iter().all(|v| v.is_finite())));
        }
    }

    #[test]
    fn lines_do_not_cross_hidden_hemisphere() {
        let mut d = Document::default();
        d.map.proj = Projection::Orthographic;
        d.map.center_lon = 0.0;
        d.map.center_lat = 0.0;
        let v = View::new(&d);
        let line = Item {
            id: 1,
            name: "l".into(),
            visible: true,
            stroke: [0, 0, 0, 255],
            fill: [0, 0, 0, 0],
            width: 1.0,
            dashed: false,
            pattern: Pattern::Solid,
            below: false,
            line: LineStyle::Solid,
            head: ArrowHead::Triangle,
            smooth: false,
            kind: Kind::Line {
                pts: vec![
                    Pos::Geo { lon: -20.0, lat: 0.0 },
                    Pos::Geo { lon: 20.0, lat: 0.0 },
                    Pos::Geo { lon: 170.0, lat: 0.0 }, // derrière le globe
                ],
                arrow_start: false,
                arrow_end: false,
                geodesic: false,
            },
        };
        let runs = route(&v, match &line.kind {
            Kind::Line { pts, .. } => pts,
            _ => unreachable!(),
        }, false);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), 2);
    }

    #[test]
    fn conformal_projections_have_no_huge_country_fills() {
        let data = Data::embedded_only();
        for proj in [Projection::Stereographic, Projection::LambertConic] {
            for (clon, clat) in [(10.0, 30.0), (-60.0, 0.0), (170.0, 0.0), (-60.0, -60.0)] {
                let mut d = Document::default();
                d.map.proj = proj;
                d.map.center_lon = clon;
                d.map.center_lat = clat;
                let v = View::new(&d);
                let center = v.xy_to_page(0.0, 0.0);
                let max_r = CONFORMAL_CLIP_RADIUS * v.scale * 1.01;
                for p in build(&d, &data) {
                    if let Prim::Path { rings, closed: true, fill: Some(c), .. } = p {
                        if c != [238, 232, 213, 255] {
                            continue; // remplissage des pays uniquement
                        }
                        for q in rings.iter().flatten() {
                            let r = ((q[0] as f64 - center[0] as f64).hypot(q[1] as f64 - center[1] as f64));
                            assert!(r <= max_r, "{proj:?} centre {clon},{clat} : sommet à {r:.0} px (> {max_r:.0})");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn polar_view_is_centered_on_the_pole() {
        let mut d = Document::default();
        d.map.proj = Projection::Polar;
        let v = View::new(&d); // centre_lat vaut 30° : la projection doit quand même viser le pôle
        let f = v.frame;
        let c = v.project(d.map.center_lon, 90.0, false).unwrap();
        assert!((c[0] - (f[0] + f[2] / 2.0)).abs() < 1e-3);
        assert!((c[1] - (f[1] + f[3] / 2.0)).abs() < 1e-3);
    }

    #[test]
    fn view_roundtrip() {
        let d = Document::default();
        let v = View::new(&d);
        let p = v.project(5.0, 45.0, false).unwrap();
        let (lo, la) = v.unproject(p).unwrap();
        assert!((lo - 5.0).abs() < 1e-3 && (la - 45.0).abs() < 1e-3);
    }
}

// ---------------------------------------------------------------- Poignées de redimensionnement

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum HandleKind {
    /// Sommet d'une ligne / flèche / polygone.
    Vertex(usize),
    /// Coin d'un rectangle (0 = A, 1 = (Bx,Ay), 2 = B, 3 = (Ax,By)).
    Corner(usize),
    /// Rayon d'un cercle ou d'un point.
    Radius,
    /// Taille d'un texte.
    TextSize,
}

pub fn handles(view: &View, item: &Item) -> Vec<(P, HandleKind)> {
    match &item.kind {
        Kind::Line { pts, .. } | Kind::Polygon { pts, .. } if pts.len() <= 80 => pts
            .iter()
            .enumerate()
            .filter_map(|(i, p)| view.pos_to_page(p).map(|q| (q, HandleKind::Vertex(i))))
            .collect(),
        Kind::Line { .. } | Kind::Polygon { .. } => vec![],
        Kind::Rect { a, b } => {
            let (Some(a), Some(b)) = (view.pos_to_page(a), view.pos_to_page(b)) else { return vec![] };
            vec![(a, HandleKind::Corner(0)), ([b[0], a[1]], HandleKind::Corner(1)), (b, HandleKind::Corner(2)), ([a[0], b[1]], HandleKind::Corner(3))]
        }
        Kind::Circle { center, radius, unit } => match (unit, center) {
            (RadiusUnit::Km, Pos::Geo { lon, lat }) => {
                let ring = km_circle(view, *lon, *lat, *radius as f64);
                if ring.len() == 72 { vec![(ring[18], HandleKind::Radius)] } else { vec![] }
            }
            _ => view.pos_to_page(center).map(|c| vec![([c[0] + radius, c[1]], HandleKind::Radius)]).unwrap_or_default(),
        },
        Kind::Point { pos, radius, .. } => view.pos_to_page(pos).map(|c| vec![([c[0] + radius, c[1]], HandleKind::Radius)]).unwrap_or_default(),
        Kind::Text { .. } => match item_shape(view, item) {
            Some(Shape::TextBox(b)) => vec![([b[0] + b[2], b[1] + b[3]], HandleKind::TextSize)],
            _ => vec![],
        },
    }
}

fn rebuild_pos(view: &View, orig: &Pos, p: P) -> Pos {
    match orig {
        Pos::Page { .. } => Pos::Page { x: p[0], y: p[1] },
        Pos::Geo { .. } => view.unproject(p).map(|(lon, lat)| Pos::Geo { lon, lat }).unwrap_or(*orig),
    }
}

/// Copie de `orig` modifiée comme si la poignée `kind` était amenée en `cur` (pixels de page).
pub fn apply_handle(view: &View, orig: &Item, kind: HandleKind, cur: P) -> Item {
    let mut it = orig.clone();
    let orig_box = match item_shape(view, orig) {
        Some(Shape::TextBox(b)) => Some(b),
        _ => None,
    };
    match (&mut it.kind, kind) {
        (Kind::Line { pts, .. } | Kind::Polygon { pts, .. }, HandleKind::Vertex(i)) => {
            if let Some(p) = pts.get(i) {
                let np = rebuild_pos(view, p, cur);
                pts[i] = np;
            }
        }
        (Kind::Rect { a, b }, HandleKind::Corner(c)) => {
            let (Some(ap), Some(bp)) = (view.pos_to_page(a), view.pos_to_page(b)) else { return it };
            match c {
                0 => *a = rebuild_pos(view, a, cur),
                2 => *b = rebuild_pos(view, b, cur),
                1 => {
                    let (na, nb) = (rebuild_pos(view, a, [ap[0], cur[1]]), rebuild_pos(view, b, [cur[0], bp[1]]));
                    *a = na;
                    *b = nb;
                }
                _ => {
                    let (na, nb) = (rebuild_pos(view, a, [cur[0], ap[1]]), rebuild_pos(view, b, [bp[0], cur[1]]));
                    *a = na;
                    *b = nb;
                }
            }
        }
        (Kind::Circle { center, radius, unit }, HandleKind::Radius) => match (&*unit, &*center) {
            (RadiusUnit::Km, Pos::Geo { lon, lat }) => {
                if let Some(g) = view.unproject(cur) {
                    *radius = haversine_km((*lon, *lat), g) as f32;
                }
            }
            _ => {
                if let Some(c) = view.pos_to_page(center) {
                    *radius = (cur[0] - c[0]).hypot(cur[1] - c[1]);
                }
            }
        },
        (Kind::Point { pos, radius, .. }, HandleKind::Radius) => {
            if let Some(c) = view.pos_to_page(pos) {
                *radius = (cur[0] - c[0]).hypot(cur[1] - c[1]).clamp(2.0, 80.0);
            }
        }
        (Kind::Text { size, .. }, HandleKind::TextSize) => {
            if let Some(b) = orig_box {
                let d0 = b[2].hypot(b[3]).max(1.0);
                let d1 = (cur[0] - b[0]).hypot(cur[1] - b[1]);
                *size = (*size * d1 / d0).clamp(6.0, 300.0);
            }
        }
        _ => {}
    }
    it
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    fn pg(x: f32, y: f32) -> Pos {
        Pos::Page { x, y }
    }

    #[test]
    fn resizing_does_not_move_the_item() {
        let d = Document::default();
        let v = View::new(&d);
        let line = Item { id: 1, name: "f".into(), visible: true, stroke: [0; 4], fill: [0; 4], width: 3.0, dashed: false, pattern: Pattern::Solid, below: false, line: LineStyle::Solid, head: ArrowHead::Triangle, smooth: false, kind: Kind::Line { pts: vec![pg(100.0, 100.0), pg(300.0, 200.0)], arrow_start: false, arrow_end: true, geodesic: false } };
        let hs = handles(&v, &line);
        assert_eq!(hs.len(), 2);
        let out = apply_handle(&v, &line, HandleKind::Vertex(1), [400.0, 250.0]);
        match out.kind {
            Kind::Line { pts, .. } => {
                assert_eq!(pts[0], pg(100.0, 100.0)); // l'autre extrémité ne bouge pas
                assert_eq!(pts[1], pg(400.0, 250.0));
            }
            _ => panic!(),
        }
        let rect = Item { kind: Kind::Rect { a: pg(10.0, 10.0), b: pg(110.0, 60.0) }, ..line.clone() };
        let r = apply_handle(&v, &rect, HandleKind::Corner(2), [200.0, 100.0]);
        assert_eq!(r.kind, Kind::Rect { a: pg(10.0, 10.0), b: pg(200.0, 100.0) });
        let r = apply_handle(&v, &rect, HandleKind::Corner(1), [150.0, 0.0]);
        assert_eq!(r.kind, Kind::Rect { a: pg(10.0, 0.0), b: pg(150.0, 60.0) });
        let circ = Item { kind: Kind::Circle { center: pg(100.0, 100.0), radius: 20.0, unit: RadiusUnit::Px }, ..line.clone() };
        let c = apply_handle(&v, &circ, HandleKind::Radius, [160.0, 100.0]);
        assert_eq!(c.kind, Kind::Circle { center: pg(100.0, 100.0), radius: 60.0, unit: RadiusUnit::Px });
        let txt = Item { kind: Kind::Text { pos: pg(300.0, 300.0), text: "abc".into(), size: 20.0, bold: false, italic: false, rot: 0.0, halo: false, align: HAlign::Left }, ..line };
        let hs = handles(&v, &txt);
        let t = apply_handle(&v, &txt, HandleKind::TextSize, [hs[0].0[0] + 30.0, hs[0].0[1] + 20.0]);
        match t.kind {
            Kind::Text { size, pos, .. } => {
                assert!(size > 20.0);
                assert_eq!(pos, pg(300.0, 300.0));
            }
            _ => panic!(),
        }
    }
}

#[cfg(test)]
mod debug_edges {
    use super::*;
    use crate::world::World;

    #[test]
    #[ignore]
    fn find_long_edges() {
        let w = World::embedded();
        for proj in [Projection::Mercator, Projection::Equirectangular] {
            for clon in [-170.0, -60.0, -10.0, 0.0, 10.0, 15.0, 20.0, 25.0, 30.0, 40.0, 100.0, 170.0, 179.0] {
                for clat in [-40.0, -35.0, -30.0, -10.0, 0.0, 20.0, 50.0] {
                    for zoom in [1.0, 2.0, 3.0, 4.0, 6.0, 8.0] {
                        let mut d = Document::default();
                        d.map.proj = proj;
                        d.map.center_lon = clon;
                        d.map.center_lat = clat;
                        d.map.zoom = zoom;
                        let v = View::new(&d);
                        let f = v.frame;
                        let inside = |p: P| p[0] > f[0] && p[0] < f[0] + f[2] && p[1] > f[1] && p[1] < f[1] + f[3];
                        for c in &w.countries {
                            for poly in &c.polys {
                                let mut out = Vec::new();
                                poly_prims(&v, poly, None, Some(Stroke { color: [0; 4], width: 1.0, dashed: false }), &mut out);
                                for p in out {
                                    if let Prim::Path { rings, .. } = p {
                                        for r in rings {
                                            let n = r.len();
                                            for i in 0..n {
                                                let (a, b) = (r[i], r[(i + 1) % n]);
                                                let len = (a[0] - b[0]).hypot(a[1] - b[1]);
                                                let x_span = (a[0] - b[0]).abs();
                                                // arête longue, quasi verticale, qui touche le cadre
                                                if len > 120.0 && x_span < len * 0.35 && (inside(a) || inside(b)) {
                                                    println!("{:?} lon0={clon} lat0={clat} z={zoom} {} edge {:?}->{:?} len={len:.0}", proj, c.name, a, b);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod debug_layers {
    use super::*;

    #[test]
    #[ignore]
    fn find_long_edges_layers() {
        for id in ["countries_50m", "rivers_110m", "lakes_110m", "lakes_50m", "rivers_50m", "admin1_50m"] {
            let Some(w) = crate::data::load(id) else { continue };
            let mut hits = 0;
            for clon in [0.0, 10.0, 20.0, 25.0, 30.0, 40.0] {
                for clat in [-40.0, -30.0, -10.0] {
                    for zoom in [2.0, 3.0, 4.0, 6.0, 9.0] {
                        let mut d = Document::default();
                        d.map.center_lon = clon;
                        d.map.center_lat = clat;
                        d.map.zoom = zoom;
                        let v = View::new(&d);
                        let f = v.frame;
                        let inside = |p: P| p[0] > f[0] && p[0] < f[0] + f[2] && p[1] > f[1] && p[1] < f[1] + f[3];
                        let st = Stroke { color: [0; 4], width: 1.0, dashed: false };
                        for c in &w.countries {
                            let mut out = Vec::new();
                            for poly in &c.polys {
                                poly_prims(&v, poly, None, Some(st), &mut out);
                            }
                            for l in &c.lines {
                                line_prims(&v, l, st, &mut out);
                            }
                            for p in out {
                                if let Prim::Path { rings, closed, .. } = p {
                                    for r in rings {
                                        let n = r.len();
                                        let segs = if closed { n } else { n - 1 };
                                        for i in 0..segs {
                                            let (a, b) = (r[i], r[(i + 1) % n]);
                                            let len = (a[0] - b[0]).hypot(a[1] - b[1]);
                                            if len > 200.0 && (inside(a) || inside(b)) && hits < 4 {
                                                hits += 1;
                                                println!("{id} lon0={clon} lat0={clat} z={zoom} {} {:?}->{:?} len={len:.0}", c.name, a, b);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod debug_build {
    use super::*;
    use crate::world::Data;
    use std::collections::HashMap;
    use std::sync::Arc;

    #[test]
    #[ignore]
    fn scan_build_output() {
        for base in ["countries_110m", "countries_50m"] {
            let mut layers = HashMap::new();
            for id in ["lakes_110m", "rivers_110m"] {
                layers.insert(id.to_string(), Arc::new(crate::data::load(id).unwrap()));
            }
            let data = Data { base: Arc::new(crate::data::load(base).unwrap()), capitals: Arc::new(crate::data::capitals()), layers };
            let mut found = 0;
            let mut lon = -10.0;
            while lon <= 70.0 {
                // balayage dense
                let mut lat = -50.0;
                while lat <= 15.0 {
                    for zoom in [4.0, 6.0, 8.0] {
                        let mut d = Document::default();
                        d.map.center_lon = lon;
                        d.map.center_lat = lat;
                        d.map.zoom = zoom;
                        let prims = build(&d, &data);
                        let f = View::new(&d).frame;
                        let inside = |p: P| p[0] > f[0] && p[0] < f[0] + f[2] && p[1] > f[1] && p[1] < f[1] + f[3];
                        for p in &prims {
                            if let Prim::Path { rings, closed, stroke: Some(_), .. } = p {
                                for r in rings {
                                    let n = r.len();
                                    if n < 3 || n == 4 && *closed { continue; }
                                    let segs = if *closed { n } else { n - 1 };
                                    for i in 0..segs {
                                        let (a, b) = (r[i], r[(i + 1) % n]);
                                        let len = (a[0] - b[0]).hypot(a[1] - b[1]);
                                        if len > 150.0 && (inside(a) || inside(b)) && found < 6 {
                                            found += 1;
                                            println!("{base} lon={lon} lat={lat} z={zoom} closed={closed} n={n} {:?}->{:?} len={len:.0}", a, b);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    lat += 2.5;
                }
                lon += 1.5;
            }
        }
    }
}
