//! Projections cartographiques (sphère de rayon 1) et utilitaires géodésiques.
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Projection {
    Equirectangular,
    Mercator,
    Sinusoidal,
    Mollweide,
    Orthographic,
    AzimuthalEqualArea,
    Stereographic,
    LambertConic,
    /// Azimutale équidistante centrée sur un pôle (Nord par défaut, Sud si `lat0 < 0`).
    Polar,
    /// Bertin 1953 (oblique, centrée sur 16,5° E / 42° N), utilisée par de nombreux fonds
    /// de carte scolaires (d-maps…). Le cadrage se fait par translation, pas par rotation.
    Bertin1953,
}

impl Projection {
    pub const ALL: [Projection; 10] = [
        Projection::Equirectangular,
        Projection::Mercator,
        Projection::Sinusoidal,
        Projection::Mollweide,
        Projection::Orthographic,
        Projection::AzimuthalEqualArea,
        Projection::Stereographic,
        Projection::LambertConic,
        Projection::Polar,
        Projection::Bertin1953,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Projection::Equirectangular => "Équirectangulaire (plate carrée)",
            Projection::Mercator => "Mercator",
            Projection::Sinusoidal => "Sinusoïdale",
            Projection::Mollweide => "Mollweide",
            Projection::Orthographic => "Orthographique (globe)",
            Projection::AzimuthalEqualArea => "Azimutale équivalente de Lambert",
            Projection::Stereographic => "Stéréographique",
            Projection::LambertConic => "Conique conforme de Lambert",
            Projection::Polar => "Polaire (azimutale équidistante)",
            Projection::Bertin1953 => "Bertin 1953 (fonds scolaires)",
        }
    }

    pub fn is_azimuthal(self) -> bool {
        matches!(
            self,
            Projection::Orthographic
                | Projection::AzimuthalEqualArea
                | Projection::Stereographic
                | Projection::Polar
        )
    }

    /// Projections dont le monde est borné par les méridiens ±180° (découpage en bande).
    pub fn is_banded(self) -> bool {
        matches!(
            self,
            Projection::Equirectangular
                | Projection::Mercator
                | Projection::Sinusoidal
                | Projection::Mollweide
        )
    }

    /// Vrai si la projection est centrée sur un pôle (le signe de `lat0` choisit le pôle).
    pub fn is_polar(self) -> bool {
        self == Projection::Polar
    }

    /// Projections dont la vue se déplace par translation (le centre de projection est fixe :
    /// pôle pour la polaire, rotation imposée pour Bertin). Les autres tournent le globe.
    pub fn pans_by_offset(self) -> bool {
        matches!(self, Projection::Polar | Projection::Bertin1953)
    }

    /// Projections obliques coupées le long d'un méridien de leur repère tourné.
    pub fn is_oblique(self) -> bool {
        self == Projection::Bertin1953
    }

    /// Emprise (largeur, hauteur) projetée du « monde entier » pour le cadrage initial.
    pub fn fit_extent(self) -> (f64, f64) {
        match self {
            Projection::Equirectangular | Projection::Sinusoidal => (2.0 * PI, PI),
            Projection::Mercator => (2.0 * PI, 6.2),
            Projection::Mollweide => (4.0 * 2f64.sqrt(), 2.0 * 2f64.sqrt()),
            Projection::Orthographic => (2.0, 2.0),
            Projection::AzimuthalEqualArea => (4.0, 4.0),
            Projection::Stereographic => (6.0, 6.0),
            Projection::LambertConic => (4.0, 4.0),
            // Disque de rayon π (distance de l'autre pôle).
            Projection::Polar => (2.0 * PI, 2.0 * PI),
            Projection::Bertin1953 => {
                let b = bertin_bounds();
                (b[2] - b[0], b[3] - b[1])
            }
        }
    }

    /// Centre (en unités projetées) du cadrage « monde entier ».
    pub fn home_xy(self) -> Option<(f64, f64)> {
        match self {
            Projection::Bertin1953 => {
                let b = bertin_bounds();
                Some(((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0))
            }
            _ => None,
        }
    }

    pub fn max_lat(self) -> f64 {
        if self == Projection::Mercator { 85.05 } else { 90.0 }
    }
}

/// Rayon (en unités projetées) du disque servant à découper les polygones des
/// projections conformes (stéréographique, conique de Lambert). Au-delà, le
/// pôle singulier est rejeté vers l'infini et les remplissages deviennent
/// aberrants. Vaut deux fois la demi-emprise maximale.
pub const CONFORMAL_CLIP_RADIUS: f64 = 6.0;

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub proj: Projection,
    pub lon0: f64,
    pub lat0: f64,
    pub std1: f64,
    pub std2: f64,
}

#[derive(Clone, Debug)]
pub struct Proj {
    p: Projection,
    l0: f64,
    f0: f64,
    n: f64,
    f: f64,
    rho0: f64,
    /// Rotation oblique (δλ, sin δφ, cos δφ) appliquée avant la projection brute.
    rot: Option<(f64, f64, f64)>,
}

/// Rotation de Bertin 1953 (d3-geo-projection : `rotate([-16.5, -42])`).
const BERTIN_ROT: (f64, f64) = (-16.5, -42.0);

/// Projection brute de Bertin 1953 (λ, φ en radians dans le repère tourné).
fn bertin_raw(mut l: f64, mut p: f64) -> (f64, f64) {
    let fu = 1.4;
    if l + p < -fu {
        let u = (l - p + 1.6) * (l + p + fu) / 8.0;
        l += u;
        p -= 0.8 * u * (p + FRAC_PI_2).sin();
    }
    // Hammer (A = 1,68, B = 2) = azimutale équivalente de (λ/2, φ), x étiré.
    let (h, ph) = (l / 2.0, p);
    let k = (2.0 / (1.0 + h.cos() * ph.cos()).max(1e-12)).sqrt();
    let mut x = 1.68 * k * ph.cos() * h.sin();
    let mut y = k * ph.sin();
    let d = (1.0 - (l * p).cos()) / 12.0;
    if y < 0.0 {
        x *= 1.0 + d;
    }
    if y > 0.0 {
        y *= 1.0 + d / 1.5 * x * x;
    }
    (x, y)
}

/// Inverse numérique (Newton) de `bertin_raw`.
fn bertin_raw_inv(x: f64, y: f64) -> Option<(f64, f64)> {
    // Point de départ : inverse de Hammer.
    let (hx, hy) = (x / 1.68, y);
    let rho = hx.hypot(hy);
    let (mut l, mut p) = if rho < 1e-12 {
        (0.0, 0.0)
    } else if rho > 2.0 {
        return None;
    } else {
        let c = 2.0 * (rho / 2.0).asin();
        let (sc, cc) = c.sin_cos();
        ((2.0 * (hx * sc).atan2(rho * cc)).clamp(-PI, PI), (hy * sc / rho).clamp(-1.0, 1.0).asin())
    };
    for _ in 0..40 {
        let (fx, fy) = bertin_raw(l, p);
        let (ex, ey) = (fx - x, fy - y);
        if ex.abs() < 1e-11 && ey.abs() < 1e-11 {
            break;
        }
        let h = 1e-7;
        let (ax, ay) = bertin_raw(l + h, p);
        let (bx, by) = bertin_raw(l, p + h);
        let (j11, j21, j12, j22) = ((ax - fx) / h, (ay - fy) / h, (bx - fx) / h, (by - fy) / h);
        let det = j11 * j22 - j12 * j21;
        if det.abs() < 1e-14 {
            return None;
        }
        let mut dl = (j22 * ex - j12 * ey) / det;
        let mut dp = (j11 * ey - j21 * ex) / det;
        let m = dl.abs().max(dp.abs());
        if m > 0.3 {
            dl *= 0.3 / m;
            dp *= 0.3 / m;
        }
        l = (l - dl).clamp(-PI, PI);
        p = (p - dp).clamp(-FRAC_PI_2, FRAC_PI_2);
    }
    let (fx, fy) = bertin_raw(l, p);
    if (fx - x).hypot(fy - y) > 1e-6 {
        return None;
    }
    Some((l, p))
}

/// Emprise [xmin, ymin, xmax, ymax] du monde en Bertin 1953.
fn bertin_bounds() -> [f64; 4] {
    static B: std::sync::OnceLock<[f64; 4]> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for i in 0..=720 {
            for l in [-PI, PI] {
                let p = -FRAC_PI_2 + PI * i as f64 / 720.0;
                let (x, y) = bertin_raw(l, p);
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            }
        }
        b
    })
}

fn tan_q(lat: f64) -> f64 {
    (FRAC_PI_4 + lat / 2.0).tan()
}

impl Proj {
    pub fn new(pa: Params) -> Self {
        let l0 = pa.lon0.to_radians();
        // Une projection polaire est toujours centrée sur l'un des deux pôles :
        // le signe de lat0 choisit le pôle, sa valeur exacte est ramenée à ±90°.
        let f0 = if pa.proj == Projection::Polar {
            if pa.lat0 >= 0.0 { FRAC_PI_2 } else { -FRAC_PI_2 }
        } else {
            pa.lat0.to_radians()
        };
        let (mut n, mut f, mut rho0) = (0.0, 0.0, 0.0);
        if pa.proj == Projection::LambertConic {
            let p1 = pa.std1.clamp(-85.0, 85.0).to_radians();
            let p2 = pa.std2.clamp(-85.0, 85.0).to_radians();
            n = if (p1 - p2).abs() < 1e-6 {
                if p1.sin().abs() < 1e-6 { 1e-6 } else { p1.sin() }
            } else {
                (p1.cos() / p2.cos()).ln() / (tan_q(p2) / tan_q(p1)).ln()
            };
            f = p1.cos() * tan_q(p1).powf(n) / n;
            let fc = f0.clamp(-1.48, 1.48);
            rho0 = f / tan_q(fc).powf(n);
        }
        let rot = if pa.proj.is_oblique() {
            let (dl, dp) = BERTIN_ROT;
            let (s, c) = dp.to_radians().sin_cos();
            Some((dl, s, c))
        } else {
            None
        };
        Proj { p: pa.proj, l0, f0, n, f, rho0, rot }
    }

    /// Coordonnées dans le repère de découpage (degrés). Identité sauf projection oblique,
    /// où la longitude rendue est mesurée depuis le méridien central tourné (coupure à ±180°).
    pub fn to_frame(&self, lon: f64, lat: f64) -> (f64, f64) {
        let Some((dl, s, c)) = self.rot else { return (lon, lat) };
        let lam = wrap_lon(lon + dl).to_radians();
        let phi = lat.to_radians();
        let (x, y, z) = (lam.cos() * phi.cos(), lam.sin() * phi.cos(), phi.sin());
        let k = z * c + x * s;
        (y.atan2(x * c - z * s).to_degrees(), k.clamp(-1.0, 1.0).asin().to_degrees())
    }

    /// Inverse de `to_frame`.
    pub fn from_frame(&self, l: f64, p: f64) -> (f64, f64) {
        let Some((dl, s, c)) = self.rot else { return (l, p) };
        let (lam, phi) = (l.to_radians(), p.to_radians());
        let (x, y, z) = (lam.cos() * phi.cos(), lam.sin() * phi.cos(), phi.sin());
        let lon = y.atan2(x * c + z * s).to_degrees() - dl;
        let lat = (z * c - x * s).clamp(-1.0, 1.0).asin().to_degrees();
        (wrap_lon(lon), lat)
    }

    /// Projection directe. `lon` en degrés (peut sortir de [-180,180], continuité conservée).
    /// `clamp` : ramène les points cachés sur le limbe (remplissage des polygones).
    pub fn forward(&self, lon: f64, lat: f64, clamp: bool) -> Option<(f64, f64)> {
        if self.rot.is_some() {
            let (l, p) = self.to_frame(lon, lat);
            return self.forward_frame(l, p, clamp);
        }
        self.forward_frame(lon, lat, clamp)
    }

    /// Projection de coordonnées déjà exprimées dans le repère de découpage (voir `to_frame`).
    pub fn forward_frame(&self, lon: f64, lat: f64, clamp: bool) -> Option<(f64, f64)> {
        if self.p == Projection::Bertin1953 {
            let l = lon.to_radians().clamp(-PI, PI);
            let p = lat.to_radians().clamp(-FRAC_PI_2, FRAC_PI_2);
            return Some(bertin_raw(l, p));
        }
        let dl = lon.to_radians() - self.l0;
        let mut phi = lat.to_radians();
        match self.p {
            Projection::Equirectangular => Some((dl, phi)),
            Projection::Mercator => {
                phi = phi.clamp(-85.05f64.to_radians(), 85.05f64.to_radians());
                Some((dl, tan_q(phi).ln()))
            }
            Projection::Sinusoidal => Some((dl * phi.cos(), phi)),
            Projection::Mollweide => {
                let mut t = phi;
                if phi.abs() < FRAC_PI_2 - 1e-7 {
                    for _ in 0..30 {
                        let den = 2.0 + 2.0 * (2.0 * t).cos();
                        if den.abs() < 1e-9 {
                            break;
                        }
                        let d = (2.0 * t + (2.0 * t).sin() - PI * phi.sin()) / den;
                        t -= d;
                        if d.abs() < 1e-10 {
                            break;
                        }
                    }
                }
                let s2 = 2f64.sqrt();
                Some((2.0 * s2 / PI * dl * t.cos(), s2 * t.sin()))
            }
            Projection::Orthographic | Projection::AzimuthalEqualArea | Projection::Stereographic => {
                let (sf, cf) = self.f0.sin_cos();
                let cosc = sf * phi.sin() + cf * phi.cos() * dl.cos();
                let mut x = phi.cos() * dl.sin();
                let mut y = cf * phi.sin() - sf * phi.cos() * dl.cos();
                match self.p {
                    Projection::Orthographic => {
                        if cosc < 0.0 {
                            if !clamp {
                                return None;
                            }
                            let r = x.hypot(y).max(1e-12);
                            x /= r;
                            y /= r;
                        }
                    }
                    Projection::AzimuthalEqualArea => {
                        let k = (2.0 / (1.0 + cosc).max(1e-9)).sqrt();
                        x *= k;
                        y *= k;
                    }
                    Projection::Stereographic => {
                        // L'antipode est rejeté à l'infini : on borne le *rayon projeté*
                        // (et non le facteur d'échelle) pour que les pays qui frôlent
                        // l'antipode ne se replient pas sur le centre de la carte.
                        // Sans découpage (graticule, libellés), on garde la limite
                        // historique pour éviter des coordonnées démesurées.
                        let min_den = if clamp { 1e-12 } else { 0.04 };
                        if 1.0 + cosc < min_den {
                            return None;
                        }
                        let k = 2.0 / (1.0 + cosc);
                        x *= k;
                        y *= k;
                        if clamp {
                            // Garde des coordonnées raisonnables pour le découpage
                            // circulaire effectué dans `scene::clip_to_disk`.
                            let r = x.hypot(y); // 2*tan(c/2)
                            let max_r = CONFORMAL_CLIP_RADIUS * 2.0;
                            if r > max_r {
                                let s = max_r / r;
                                x *= s;
                                y *= s;
                            }
                        }
                    }
                    _ => unreachable!(), // Orthographique et azimutale équivalente ci-dessus
                }
                Some((x, y))
            }
            Projection::LambertConic => {
                phi = phi.clamp(-1.48, 1.48);
                let rho = self.f / tan_q(phi).powf(self.n);
                let th = self.n * dl;
                Some((rho * th.sin(), self.rho0 - rho * th.cos()))
            }
            Projection::Bertin1953 => unreachable!(), // traité plus haut
            Projection::Polar => {
                // Azimutale équidistante : la distance au pôle est l'angle polaire.
                // Pôle Nord : r = π/2 - φ, y = -r cos(Δλ) (le sud est en bas).
                // Pôle Sud : r = π/2 + φ, y = +r cos(Δλ) (le nord est en haut).
                let s = if self.f0 >= 0.0 { 1.0 } else { -1.0 };
                let r = (FRAC_PI_2 - s * phi).clamp(0.0, PI);
                Some((r * dl.sin(), -s * r * dl.cos()))
            }
        }
    }

    /// Projection inverse -> (lon, lat) en degrés, lon dans [-180, 180].
    pub fn inverse(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.p == Projection::Bertin1953 {
            let (l, p) = bertin_raw_inv(x, y)?;
            return Some(self.from_frame(l.to_degrees(), p.to_degrees()));
        }
        let (lam, phi) = match self.p {
            Projection::Equirectangular => (x, y),
            Projection::Mercator => (x, 2.0 * y.exp().atan() - FRAC_PI_2),
            Projection::Sinusoidal => {
                let c = y.cos();
                if c.abs() < 1e-9 {
                    return None;
                }
                (x / c, y)
            }
            Projection::Mollweide => {
                let s2 = 2f64.sqrt();
                if (y / s2).abs() > 1.0 {
                    return None;
                }
                let t = (y / s2).asin();
                let phi = ((2.0 * t + (2.0 * t).sin()) / PI).clamp(-1.0, 1.0).asin();
                let c = t.cos();
                if c.abs() < 1e-9 {
                    return None;
                }
                (PI * x / (2.0 * s2 * c), phi)
            }
            Projection::Orthographic | Projection::AzimuthalEqualArea | Projection::Stereographic => {
                let rho = x.hypot(y);
                let (sf, cf) = self.f0.sin_cos();
                if rho < 1e-12 {
                    (0.0, self.f0)
                } else {
                    let c = match self.p {
                        Projection::Orthographic => {
                            if rho > 1.0 {
                                return None;
                            }
                            rho.asin()
                        }
                        Projection::AzimuthalEqualArea => {
                            if rho > 2.0 {
                                return None;
                            }
                            2.0 * (rho / 2.0).asin()
                        }
                        _ => 2.0 * (rho / 2.0).atan(),
                    };
                    let (sc, cc) = c.sin_cos();
                    let phi = (cc * sf + y * sc * cf / rho).clamp(-1.0, 1.0).asin();
                    let lam = (x * sc).atan2(rho * cf * cc - y * sf * sc);
                    (lam, phi)
                }
            }
            Projection::LambertConic => {
                let s = self.n.signum();
                let dx = x;
                let dy = self.rho0 - y;
                let rho = s * dx.hypot(dy);
                let th = (s * dx).atan2(s * dy);
                let phi = if rho.abs() < 1e-12 {
                    s * FRAC_PI_2
                } else {
                    2.0 * (self.f / rho).powf(1.0 / self.n).atan() - FRAC_PI_2
                };
                (th / self.n, phi)
            }
            Projection::Polar => {
                let s = if self.f0 >= 0.0 { 1.0 } else { -1.0 };
                let r = x.hypot(y);
                if r > PI + 1e-9 {
                    return None;
                }
                let phi = s * (FRAC_PI_2 - r.min(PI));
                // Au pôle, la longitude est indéterminée : on choisit lon0.
                let lam = if r < 1e-12 { 0.0 } else { x.atan2(-s * y) };
                (lam, phi)
            }
            Projection::Bertin1953 => unreachable!(),
        };
        if !lam.is_finite() || !phi.is_finite() || (lam.abs() > PI + 1e-6 && self.p.is_banded()) {
            return None;
        }
        let lon = (lam + self.l0).to_degrees();
        Some((wrap_lon(lon), phi.to_degrees()))
    }
}

pub fn wrap_lon(mut lon: f64) -> f64 {
    while lon > 180.0 {
        lon -= 360.0;
    }
    while lon < -180.0 {
        lon += 360.0;
    }
    lon
}

const R_KM: f64 = 6371.0088;

pub fn haversine_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (l1, p1) = (a.0.to_radians(), a.1.to_radians());
    let (l2, p2) = (b.0.to_radians(), b.1.to_radians());
    let h = ((p2 - p1) / 2.0).sin().powi(2) + p1.cos() * p2.cos() * ((l2 - l1) / 2.0).sin().powi(2);
    2.0 * R_KM * h.sqrt().min(1.0).asin()
}

/// Point à `km` du point (lon,lat) selon le cap `bearing` (degrés).
pub fn destination(lon: f64, lat: f64, bearing: f64, km: f64) -> (f64, f64) {
    let d = km / R_KM;
    let (l1, p1, b) = (lon.to_radians(), lat.to_radians(), bearing.to_radians());
    let p2 = (p1.sin() * d.cos() + p1.cos() * d.sin() * b.cos()).clamp(-1.0, 1.0).asin();
    let l2 = l1 + (b.sin() * d.sin() * p1.cos()).atan2(d.cos() - p1.sin() * p2.sin());
    (l2.to_degrees(), p2.to_degrees())
}

/// Points du grand cercle a -> b (inclus), un point tous les `step_deg` degrés.
/// Les longitudes sont rendues continues à partir de `a`.
pub fn great_circle(a: (f64, f64), b: (f64, f64), step_deg: f64) -> Vec<(f64, f64)> {
    let v = |lon: f64, lat: f64| {
        let (l, p) = (lon.to_radians(), lat.to_radians());
        [p.cos() * l.cos(), p.cos() * l.sin(), p.sin()]
    };
    let (va, vb) = (v(a.0, a.1), v(b.0, b.1));
    let dot = (va[0] * vb[0] + va[1] * vb[1] + va[2] * vb[2]).clamp(-1.0, 1.0);
    let om = dot.acos();
    let n = ((om.to_degrees() / step_deg.max(0.1)).ceil() as usize).max(1);
    let mut out = Vec::with_capacity(n + 1);
    let mut prev = a.0;
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let (p, q) = if om < 1e-9 {
            (1.0 - t, t)
        } else {
            (((1.0 - t) * om).sin() / om.sin(), (t * om).sin() / om.sin())
        };
        let w = [p * va[0] + q * vb[0], p * va[1] + q * vb[1], p * va[2] + q * vb[2]];
        let mut lon = w[1].atan2(w[0]).to_degrees();
        while lon - prev > 180.0 {
            lon -= 360.0;
        }
        while lon - prev < -180.0 {
            lon += 360.0;
        }
        prev = lon;
        out.push((lon, w[2].clamp(-1.0, 1.0).asin().to_degrees()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_projections() {
        for proj in Projection::ALL {
            let pr = Proj::new(Params { proj, lon0: 10.0, lat0: 45.0, std1: 30.0, std2: 60.0 });
            for &(lon, lat) in &[(12.0, 40.0), (-20.0, 55.0), (30.0, 20.0), (0.0, 50.0)] {
                let (x, y) = pr.forward(lon, lat, false).expect("visible");
                let (lo, la) = pr.inverse(x, y).expect("inverse");
                assert!(
                    (lo - lon).abs() < 1e-5 && (la - lat).abs() < 1e-5,
                    "{proj:?} {lon},{lat} -> {lo},{la}"
                );
            }
        }
    }

    #[test]
    fn polar_projections() {
        for (lat0, pole) in [(90.0, 90.0), (-90.0, -90.0)] {
            let pr = Proj::new(Params { proj: Projection::Polar, lon0: 10.0, lat0, std1: 0.0, std2: 0.0 });
            // Le centre est le pôle, quelle que soit la latitude demandée.
            let (x, y) = pr.forward(10.0, lat0, false).unwrap();
            assert!(x.abs() < 1e-9 && y.abs() < 1e-9);
            for &(lon, lat) in &[(12.0, 80.0), (-20.0, 40.0), (30.0, -20.0), (170.0, 5.0)] {
                let (x, y) = pr.forward(lon, lat, false).expect("visible");
                let (lo, la) = pr.inverse(x, y).expect("inverse");
                assert!(
                    (wrap_lon(lo - lon)).abs() < 1e-6 && (la - lat).abs() < 1e-6,
                    "lat0={lat0} {lon},{lat} -> {lo},{la}"
                );
            }
            // L'autre pôle est sur le limbe.
            let (x, y) = pr.forward(10.0, -pole, false).unwrap();
            assert!((x.hypot(y) - PI).abs() < 1e-6);
        }
        assert!(Projection::Polar.is_azimuthal());
        assert!(!Projection::Polar.is_banded());
    }

    #[test]
    fn stereographic_clamp_bounds_the_radius() {
        let pr = Proj::new(Params { proj: Projection::Stereographic, lon0: 0.0, lat0: 0.0, std1: 0.0, std2: 0.0 });
        // Près de l'antipode (180°, 0°), le rayon projeté doit être borné. Avec
        // l'ancien clamp sur le facteur d'échelle, sin(c) -> 0 ramenait ces
        // sommets vers le centre et produisait des pays « plaque » sur la carte.
        for lat in [0.1, 1.0, 5.0, 20.0] {
            let (x, y) = pr.forward(180.0, lat, true).unwrap();
            let r = x.hypot(y);
            assert!(r <= CONFORMAL_CLIP_RADIUS * 2.0 + 1e-6, "lat={lat} r={r}");
            assert!(r > 1.0, "lat={lat} r={r} : le sommet ne doit pas se replier au centre");
        }
    }

    #[test]
    fn bertin_rotation_and_inverse() {
        let pr = Proj::new(Params { proj: Projection::Bertin1953, lon0: 0.0, lat0: 0.0, std1: 0.0, std2: 0.0 });
        let (l, p) = pr.to_frame(16.5, 42.0);
        assert!(l.abs() < 1e-9 && p.abs() < 1e-9, "{l} {p}");
        for &(lon, lat) in &[(2.35, 48.85), (139.7, 35.7), (-46.6, -23.5), (-118.2, 34.0), (151.2, -33.9), (0.0, -80.0)] {
            let (fl, fp) = pr.to_frame(lon, lat);
            let (bl, bp) = pr.from_frame(fl, fp);
            assert!((wrap_lon(bl - lon)).abs() < 1e-9 && (bp - lat).abs() < 1e-9);
            let (x, y) = pr.forward(lon, lat, false).unwrap();
            let (lo, la) = pr.inverse(x, y).expect("inverse");
            assert!((wrap_lon(lo - lon)).abs() < 1e-5 && (la - lat).abs() < 1e-5, "{lon},{lat} -> {lo},{la}");
        }
        // Paris est à l'ouest de Tokyo, Le Cap au sud de Paris.
        let paris = pr.forward(2.35, 48.85, false).unwrap();
        let tokyo = pr.forward(139.7, 35.7, false).unwrap();
        let cape = pr.forward(18.4, -33.9, false).unwrap();
        assert!(paris.0 < tokyo.0 && cape.1 < paris.1);
        let (w, h) = Projection::Bertin1953.fit_extent();
        assert!(w > h && h > 1.0, "{w} {h}");
    }

    #[test]
    fn distances() {
        let d = haversine_km((2.35, 48.85), (-0.12, 51.5)); // Paris-Londres
        assert!((d - 343.0).abs() < 5.0, "{d}");
        let (lo, la) = destination(0.0, 0.0, 90.0, 111.19);
        assert!((lo - 1.0).abs() < 0.01 && la.abs() < 0.01);
    }
}
