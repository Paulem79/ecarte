//! Interface egui : barre d'outils, canevas, panneaux de propriétés.
use crate::doc::*;
use crate::export::{self, Format};
use crate::geo::{haversine_km, Projection};
use crate::logs;
use crate::update;
use crate::scene::{self, Prim, View, P};
use crate::data::{self, Availability, DsKind, Settings, SyncOutcome};
use crate::world::{Data, World};
use eframe::egui::{self, epaint, Align2, Color32, FontId, Pos2, Rect, Sense, Vec2};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

// ------------------------------------------------------------ Outils

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    Select,
    Pan,
    Text,
    Point,
    Circle,
    Line,
    Arrow,
    Polyline,
    /// Flèche courbe : clics, lissée.
    CurveArrow,
    Rect,
    Polygon,
    Capital,
    City,
    Paint,
    /// Aplat sur le fond importé (pot de peinture).
    Bucket,
    /// Placement d'un point de calage du fond importé (hors barre d'outils).
    Calib,
    /// Recadrage du fond importé à la souris (hors barre d'outils).
    Crop,
}

impl Tool {
    const ALL: [(Tool, &'static str, &'static str); 15] = [
        (Tool::Select, "⬉", "Sélection / déplacer (S)"),
        (Tool::Pan, "✋", "Déplacer la carte (molette = zoom) (H)"),
        (Tool::Text, "T", "Texte (T)"),
        (Tool::Point, "●", "Point (P)"),
        (Tool::Circle, "◯", "Cercle : glisser depuis le centre (C)"),
        (Tool::Line, "╱", "Ligne : glisser (L)"),
        (Tool::Arrow, "➚", "Flèche : glisser (A)"),
        (Tool::Polyline, "〰", "Polyligne : clics, double-clic pour finir"),
        (Tool::CurveArrow, "↝", "Flèche courbe : clics, double-clic pour finir (F)"),
        (Tool::Rect, "▭", "Rectangle : glisser (R)"),
        (Tool::Polygon, "⬠", "Polygone : clics, double-clic pour finir (G)"),
        (Tool::Capital, "", "Capitale d'un pays : clic sur le pays (M)"),
        (Tool::City, "⌖", "Placer une ville (V) : recherche ou coordonnées"),
        (Tool::Paint, "🖌", "Colorier un pays (clic droit = effacer) (K)"),
        (Tool::Bucket, "🪣", "Aplat sur le fond importé : clic dans une zone fermée (clic droit = effacer) (B)"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Map,
    Page,
    Items,
    Legend,
    Fond,
    Data,
    Export,
}

/// Action en attente d'une confirmation (modifications non enregistrées).
#[derive(Clone)]
enum Pending {
    Quit,
    New,
    Open(Option<PathBuf>),
}

enum SyncMsg {
    Item(String, SyncOutcome),
    Done,
}

enum Drag {
    None,
    Pan,
    Move { orig: Item, start: P },
    Handle { orig: Item, kind: scene::HandleKind },
    Create { id: u32, start: P },
}

// ------------------------------------------------------------ Cache d'affichage

enum U {
    Fill { verts: Vec<P>, idx: Vec<u32>, color: Color32, bounds: [f32; 4] },
    Stroke { pts: Vec<P>, closed: bool, color: Color32, width: f32, dashed: bool },
    Circle { c: P, r: f32, fill: Option<Color32>, stroke: Option<(Color32, f32, bool)> },
    Text { pos: P, text: String, size: f32, color: Color32, align: HAlign, rot: f32, halo: Option<Color32> },
    Image { data: crate::basemap::ImgBytes, white: bool, verts: Vec<P>, uvs: Vec<[f32; 2]>, idx: Vec<u32>, opacity: f32 },
    ClipBegin([f32; 4]),
    ClipEnd,
}

fn c32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

fn convert(prims: &[Prim]) -> Vec<U> {
    let mut out = Vec::with_capacity(prims.len() * 2);
    for p in prims {
        match p {
            Prim::ClipBegin(r) => out.push(U::ClipBegin(*r)),
            Prim::ClipEnd => out.push(U::ClipEnd),
            Prim::Image(ip) => out.push(U::Image {
                data: ip.data.clone(),
                white: ip.white_transparent,
                verts: ip.verts.clone(),
                uvs: ip.uvs.clone(),
                idx: ip.idx.clone(),
                opacity: ip.opacity,
            }),
            Prim::Path { rings, closed, fill, stroke } => {
                if let (Some(f), true) = (fill, *closed) {
                    let mut flat: Vec<f64> = Vec::new();
                    let mut verts: Vec<P> = Vec::new();
                    let mut holes: Vec<usize> = Vec::new();
                    for (i, r) in rings.iter().enumerate() {
                        if i > 0 {
                            holes.push(verts.len());
                        }
                        for q in r {
                            flat.push(q[0] as f64);
                            flat.push(q[1] as f64);
                            verts.push(*q);
                        }
                    }
                    if let Ok(idx) = earcutr::earcut(&flat, &holes, 2) {
                        if !idx.is_empty() {
                            let b = scene_bounds(&verts);
                            out.push(U::Fill { verts, idx: idx.into_iter().map(|i| i as u32).collect(), color: c32(*f), bounds: b });
                        }
                    }
                }
                if let Some(s) = stroke {
                    for r in rings {
                        let r = clean_path(r, *closed);
                        if r.len() >= 2 {
                            out.push(U::Stroke { pts: r, closed: *closed, color: c32(s.color), width: s.width, dashed: s.dashed });
                        }
                    }
                }
            }
            Prim::Circle { c, r, fill, stroke } => out.push(U::Circle {
                c: *c,
                r: *r,
                fill: fill.map(c32),
                stroke: stroke.map(|s| (c32(s.color), s.width, s.dashed)),
            }),
            Prim::Text { pos, text, size, color, align, rot, halo, .. } => out.push(U::Text {
                pos: *pos,
                text: text.clone(),
                size: *size,
                color: c32(*color),
                align: *align,
                rot: *rot,
                halo: halo.map(c32),
            }),
        }
    }
    out
}

fn scene_bounds(v: &[P]) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for p in v {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    b
}

// ------------------------------------------------------------ Application

pub struct EcarteApp {
    doc: Document,
    snapshot: Document,
    undo: Vec<Document>,
    redo: Vec<Document>,
    pending_undo: Option<Document>,
    data: Arc<Data>,
    loaded: HashMap<String, Arc<World>>,
    data_key: String,
    settings: Settings,
    sync_rx: Option<mpsc::Receiver<SyncMsg>>,
    sync_log: Vec<String>,
    upd_rx: Option<mpsc::Receiver<UpdMsg>>,
    upd: UpdState,
    cache: Vec<U>,
    dirty: bool,

    tool: Tool,
    tab: Tab,
    selected: Option<u32>,
    drag: Drag,
    draft: Vec<Pos>,

    cur_stroke: Rgba,
    cur_fill: Rgba,
    cur_width: f32,
    paint_color: Rgba,
    paint_pattern: Pattern,
    cur_line: LineStyle,
    cur_head: ArrowHead,
    /// Outil aplat : coupures des traits refermées (px de l'image).
    fill_gap: u32,
    cap_with_name: bool,
    city_open: bool,
    city_query: String,
    city_manual_name: String,
    city_lon: f64,
    city_lat: f64,
    city_with_name: bool,

    path: Option<PathBuf>,
    status: String,

    fmt: Format,
    dpi: f32,
    jpg_quality: u8,
    export_rx: Option<mpsc::Receiver<Result<String, String>>>,

    /// Document tel qu'enregistré (pour signaler les modifications non enregistrées).
    saved: Document,
    confirm: Option<Pending>,
    allow_close: bool,
    textures: Textures,
    /// Point de calage en attente d'un clic sur l'image.
    calib_target: Option<crate::basemap::CtrlPoint>,
    calib_query: String,
    calib_lon: f64,
    calib_lat: f64,
    pdf_pages: usize,
    /// Coin de départ du recadrage à la souris (pixels de l'image).
    crop_start: Option<(f64, f64)>,
}

impl EcarteApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.spacing.item_spacing = Vec2::new(6.0, 4.0);
        cc.egui_ctx.set_global_style(style);
        let doc = Document::default();
        EcarteApp {
            snapshot: doc.clone(),
            doc,
            undo: vec![],
            redo: vec![],
            pending_undo: None,
            data: Arc::new(Data::embedded_only()),
            loaded: HashMap::new(),
            data_key: String::new(),
            settings: Settings::load(),
            sync_rx: None,
            sync_log: vec![],
            upd_rx: None,
            upd: UpdState::Idle,
            cache: vec![],
            dirty: true,
            tool: Tool::Select,
            tab: Tab::Map,
            selected: None,
            drag: Drag::None,
            draft: vec![],
            cur_stroke: [200, 30, 30, 255],
            cur_fill: [200, 30, 30, 60],
            cur_width: 3.0,
            paint_color: [230, 160, 70, 255],
            paint_pattern: Pattern::Solid,
            cur_line: LineStyle::Solid,
            cur_head: ArrowHead::Triangle,
            fill_gap: 1,
            cap_with_name: true,
            city_open: false,
            city_query: String::new(),
            city_manual_name: String::new(),
            city_lon: 0.0,
            city_lat: 0.0,
            city_with_name: true,
            path: None,
            status: "Prêt. Molette = zoom carte, outil ✋ = déplacer.".into(),
            fmt: Format::Png,
            dpi: 150.0,
            jpg_quality: 90,
            export_rx: None,
            saved: Document::default(),
            confirm: None,
            allow_close: false,
            textures: HashMap::new(),
            calib_target: None,
            calib_query: String::new(),
            calib_lon: 0.0,
            calib_lat: 0.0,
            pdf_pages: 1,
            crop_start: None,
        }
    }

    fn modified(&self) -> bool {
        self.doc != self.saved
    }

    /// Exécute l'action, ou demande d'abord quoi faire des modifications non enregistrées.
    fn request(&mut self, a: Pending) {
        if self.modified() {
            self.confirm = Some(a);
        } else {
            self.run_pending(a);
        }
    }

    fn run_pending(&mut self, a: Pending) {
        match a {
            Pending::Quit => {
                self.allow_close = true;
            }
            Pending::New => {
                self.set_doc(Document::default());
                self.path = None;
                self.status = "Nouvelle carte.".into();
            }
            Pending::Open(Some(p)) => self.open_path(p),
            Pending::Open(None) => self.open(),
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(a) = self.confirm.clone() else { return };
        let mut choice: Option<u8> = None;
        egui::Window::new("Modifications non enregistrées")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label("La carte a été modifiée depuis le dernier enregistrement.");
                ui.horizontal(|ui| {
                    if ui.button("Enregistrer").clicked() {
                        choice = Some(0);
                    }
                    if ui.button("Ne pas enregistrer").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Annuler").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        choice = Some(2);
                    }
                });
            });
        match choice {
            Some(0) => {
                self.confirm = None;
                if self.save(false) {
                    self.run_pending(a);
                }
            }
            Some(1) => {
                self.confirm = None;
                self.run_pending(a);
            }
            Some(_) => self.confirm = None,
            None => {}
        }
        if self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Importe un fond de carte (image, SVG, PDF) et le pose dans le cadre.
    fn import_base(&mut self, path: PathBuf, page: usize) {
        match crate::basemap::import(&path, page) {
            Ok((mut img, pages)) => {
                self.pdf_pages = pages;
                // Le fond est posé sur la vue « monde entier » : le zoom et le
                // déplacement restent ensuite libres, le fond suit la carte.
                self.doc.map.zoom = 1.0;
                self.doc.map.pan = [0.0, 0.0];
                let view = View::new(&self.doc);
                img.fit_to_frame(&view);
                let first = self.doc.map.image.is_none();
                if let Some(old) = &self.doc.map.image {
                    // Réimport (autre page) : garde les réglages d'affichage.
                    img.opacity = old.opacity;
                    img.above = old.above;
                    img.white_transparent = old.white_transparent;
                }
                self.doc.map.image = Some(img);
                if first {
                    // Un fond importé remplace d'ordinaire le fond généré ; le quadrillage
                    // n'a de sens qu'une fois le fond calé.
                    self.doc.map.show_base = false;
                    self.doc.map.graticule.show = false;
                    self.doc.map.graticule.labels = false;
                    if self.doc.frame.style == FrameStyle::Ticks {
                        self.doc.frame.style = FrameStyle::Simple;
                    }
                    self.doc.frame.scale_bar = false;
                }
                self.tab = Tab::Fond;
                logs::info(&format!("fond importé : {}", path.display()));
                self.status = if pages > 1 {
                    format!("Fond importé : page {} sur {pages} de {}", page + 1, path.display())
                } else {
                    format!("Fond importé : {}", path.display())
                };
            }
            Err(e) => {
                logs::error(&format!("import du fond {} : {e}", path.display()));
                self.status = format!("Import impossible : {e}");
            }
        }
    }

    fn pick_base(&mut self) {
        let Some(p) = rfd::FileDialog::new()
            .add_filter("Fond de carte (image, SVG, PDF)", &["png", "jpg", "jpeg", "svg", "pdf"])
            .pick_file()
        else {
            return;
        };
        self.import_base(p, 0);
    }

    /// Fichiers glissés sur la fenêtre : carte .ecarte ou fond à importer.
    fn handle_drops(&mut self, ctx: &egui::Context) {
        let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        for p in files {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if ext == "ecarte" {
                self.request(Pending::Open(Some(p)));
            } else if crate::basemap::is_importable(&p) {
                self.import_base(p, 0);
            } else {
                self.status = format!("Format non pris en charge : {}", p.display());
            }
        }
    }

    /// Recadre la vue sur le monde entier (selon la projection).
    fn reset_view(&mut self) {
        let m = &mut self.doc.map;
        m.zoom = 1.0;
        m.pan = [0.0, 0.0];
        m.center_lon = 0.0;
        m.center_lat = if m.proj.is_polar() { if m.center_lat >= 0.0 { 90.0 } else { -90.0 } } else { 0.0 };
    }

    /// Zoom d'un facteur `f` en gardant fixe le point de page `at` (curseur).
    fn zoom_at(&mut self, view: &View, f: f64, at: Option<P>) {
        let m = &mut self.doc.map;
        let nz = (m.zoom * f).clamp(0.3, 400.0);
        let f = nz / m.zoom;
        if (f - 1.0).abs() < 1e-9 {
            return;
        }
        m.zoom = nz;
        let Some(h) = at else { return };
        let fr = view.frame;
        let fc = [fr[0] + fr[2] / 2.0, fr[1] + fr[3] / 2.0];
        if m.proj.pans_by_offset() {
            let (hx, hy) = view.page_to_xy(h);
            let (cx, cy) = view.page_to_xy(fc);
            m.pan[0] += (hx - cx) * (1.0 - 1.0 / f);
            m.pan[1] += (hy - cy) * (1.0 - 1.0 / f);
        } else {
            let k = (1.0 - 1.0 / f) as f32;
            let target = [fc[0] + (h[0] - fc[0]) * k, fc[1] + (h[1] - fc[1]) * k];
            if let Some((lo, la)) = view.unproject(target) {
                m.center_lon = lo;
                m.center_lat = la.clamp(-85.0, 85.0);
            }
        }
    }

    /// Déplace la vue de (dx, dy) pixels de page (la carte suit la souris).
    fn pan_by(&mut self, view: &View, dx: f32, dy: f32) {
        let m = &mut self.doc.map;
        if m.proj.pans_by_offset() {
            m.pan[0] -= dx as f64 / view.scale;
            m.pan[1] += dy as f64 / view.scale;
            return;
        }
        let f = view.frame;
        let c = [f[0] + f[2] / 2.0 - dx, f[1] + f[3] / 2.0 - dy];
        if let Some((lo, la)) = view.unproject(c) {
            m.center_lon = lo;
            m.center_lat = la.clamp(-85.0, 85.0);
        }
    }

    /// Charge (ou recharge) les textures des fonds importés présents dans le cache d'affichage.
    fn ensure_textures(&mut self, ctx: &egui::Context) {
        let max_side = ctx.input(|i| i.max_texture_side).clamp(1024, 8192) as u32;
        let mut wanted = Vec::new();
        for u in &self.cache {
            if let U::Image { data, white, .. } = u {
                wanted.push((data.clone(), *white));
            }
        }
        self.textures.retain(|k, _| wanted.iter().any(|(d, w)| (d.key, *w) == *k));
        for (data, white) in wanted {
            if self.textures.contains_key(&(data.key, white)) {
                continue;
            }
            let Some(img) = crate::basemap::decoded(&data, white) else { continue };
            let img = if img.width().max(img.height()) > max_side {
                let k = max_side as f32 / img.width().max(img.height()) as f32;
                Arc::new(image::imageops::resize(
                    img.as_ref(),
                    ((img.width() as f32 * k) as u32).max(1),
                    ((img.height() as f32 * k) as u32).max(1),
                    image::imageops::FilterType::Triangle,
                ))
            } else {
                img
            };
            let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            let tex = ctx.load_texture(format!("fond-{}-{white}", data.key), ci, egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR });
            self.textures.insert((data.key, white), tex);
        }
    }

    fn rebuild(&mut self) {
        let prims = scene::build(&self.doc, &self.data);
        self.cache = convert(&prims);
        self.dirty = false;
    }

    fn set_doc(&mut self, d: Document) {
        self.doc = d.clone();
        self.snapshot = d;
        self.undo.clear();
        self.redo.clear();
        self.pending_undo = None;
        self.selected = None;
        self.draft.clear();
        self.dirty = true;
        self.saved = self.doc.clone();
    }

    fn do_undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.doc.clone());
            self.doc = prev.clone();
            self.snapshot = prev;
            self.dirty = true;
        }
    }

    fn do_redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.doc.clone());
            self.doc = next.clone();
            self.snapshot = next;
            self.dirty = true;
        }
    }

    fn save(&mut self, as_new: bool) -> bool {
        let ok = self.save_inner(as_new);
        if ok {
            self.saved = self.doc.clone();
        }
        ok
    }

    fn save_inner(&mut self, as_new: bool) -> bool {
        let path = if as_new || self.path.is_none() {
            rfd::FileDialog::new().add_filter("Carte E-cart-é", &["ecarte"]).set_file_name("carte.ecarte").save_file()
        } else {
            self.path.clone()
        };
        let Some(mut p) = path else {
            self.status = "Enregistrement annulé (ou boîte de dialogue indisponible : voir Aide > Ouvrir les logs)".into();
            logs::info("enregistrement : aucun chemin choisi (annulé ou dialogue indisponible)");
            return false;
        };
        if p.extension().is_none() {
            p.set_extension("ecarte");
        }
        match std::fs::write(&p, self.doc.to_json()) {
            Ok(()) => {
                logs::info(&format!("enregistré : {}", p.display()));
                self.status = format!("Enregistré : {}", p.display());
                self.path = Some(p);
                true
            }
            Err(e) => {
                logs::error(&format!("enregistrement {} : {e}", p.display()));
                self.status = format!("Erreur d'enregistrement : {e}");
                false
            }
        }
    }

    fn open(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter("Carte E-cart-é", &["ecarte"]).pick_file() else {
            logs::info("ouverture : aucun fichier choisi (annulé ou dialogue indisponible)");
            return;
        };
        self.open_path(p);
    }

    pub fn open_path(&mut self, p: PathBuf) {
        if crate::basemap::is_importable(&p) {
            self.import_base(p, 0);
            return;
        }
        match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|s| Document::from_json(&s)) {
            Ok(d) => {
                self.set_doc(d);
                self.saved = self.doc.clone();
                logs::info(&format!("ouvert : {}", p.display()));
                self.status = format!("Ouvert : {}", p.display());
                self.path = Some(p);
            }
            Err(e) => {
                logs::error(&format!("ouverture {} : {e}", p.display()));
                self.status = format!("Erreur d'ouverture : {e}");
            }
        }
    }

    fn start_export(&mut self) {
        let fmt = self.fmt;
        let name = self.path.as_ref().and_then(|p| p.file_stem()).and_then(|s| s.to_str()).unwrap_or("carte").to_string();
        let Some(mut p) = rfd::FileDialog::new()
            .add_filter(fmt.ext(), &[fmt.ext()])
            .set_file_name(format!("{name}.{}", fmt.ext()))
            .save_file()
        else {
            logs::info("export : aucun chemin choisi (annulé ou dialogue indisponible)");
            self.status = "Export annulé (ou boîte de dialogue indisponible : voir Aide > Ouvrir les logs)".into();
            return;
        };
        if p.extension().is_none() {
            p.set_extension(fmt.ext());
        }
        let (doc, data, dpi, q) = (self.doc.clone(), self.data.clone(), self.dpi, self.jpg_quality);
        let (tx, rx) = mpsc::channel();
        self.export_rx = Some(rx);
        self.status = "Export en cours…".into();
        std::thread::spawn(move || {
            let r = export::export(&doc, &data, &p, fmt, dpi, q).map(|_| format!("Exporté : {}", p.display()));
            match &r {
                Ok(m) => logs::info(m),
                Err(e) => logs::error(&format!("export {} : {e}", p.display())),
            }
            let _ = tx.send(r);
        });
    }

    /// Style de trait / pointe / lissage choisis dans la barre d'outils pour un nouvel élément.
    fn apply_line_defaults(&mut self, id: u32, tool: Tool) {
        let (line, head) = (self.cur_line, self.cur_head);
        if let Some(it) = self.doc.item_mut(id) {
            it.line = line;
            if matches!(tool, Tool::Arrow | Tool::CurveArrow) {
                it.head = head;
            }
            it.smooth = tool == Tool::CurveArrow;
        }
    }

    fn style_for_new(&self) -> (Rgba, Rgba, f32) {
        (self.cur_stroke, self.cur_fill, self.cur_width)
    }

    fn delete_selected(&mut self) {
        if let Some(id) = self.selected.take() {
            self.doc.items.retain(|i| i.id != id);
        }
    }

    fn duplicate_selected(&mut self) {
        let Some(id) = self.selected else { return };
        let Some(it) = self.doc.items.iter().find(|i| i.id == id).cloned() else { return };
        let view = View::new(&self.doc);
        let mut copy = scene::moved(&view, &it, 24.0, 24.0);
        copy.id = self.doc.next_id;
        copy.name = format!("{} (copie)", it.name);
        self.doc.next_id += 1;
        self.selected = Some(copy.id);
        self.doc.items.push(copy);
    }
}

// ------------------------------------------------------------ Panneaux

/// Bouton de couleur qui n'écrit la couleur que si l'utilisateur la change : la conversion
/// d'egui (couleurs semi-transparentes) n'est pas exacte et modifierait sinon le document
/// à chaque affichage (fausse « modification », pile d'annulation polluée).
fn pattern_combo(ui: &mut egui::Ui, id: &str, p: &mut Pattern) {
    egui::ComboBox::from_id_salt(id).selected_text(p.label()).width(150.0).show_ui(ui, |ui| {
        for q in Pattern::ALL {
            ui.selectable_value(p, q, q.label());
        }
    });
}

fn line_style_combo(ui: &mut egui::Ui, id: &str, v: &mut LineStyle) {
    egui::ComboBox::from_id_salt(id).selected_text(v.label()).width(150.0).show_ui(ui, |ui| {
        for q in LineStyle::ALL {
            ui.selectable_value(v, q, q.label());
        }
    });
}

fn head_combo(ui: &mut egui::Ui, id: &str, v: &mut ArrowHead) {
    egui::ComboBox::from_id_salt(id).selected_text(v.label()).width(150.0).show_ui(ui, |ui| {
        for q in ArrowHead::ALL {
            ui.selectable_value(v, q, q.label());
        }
    });
}

fn color_btn(ui: &mut egui::Ui, c: &mut Rgba) -> egui::Response {
    let mut tmp = *c;
    let r = ui.color_edit_button_srgba_unmultiplied(&mut tmp);
    if r.changed() {
        *c = tmp;
    }
    r
}

fn rgba_edit(ui: &mut egui::Ui, label: &str, c: &mut Rgba) {
    ui.horizontal(|ui| {
        color_btn(ui, c);
        ui.label(label);
    });
}

fn pos_edit(ui: &mut egui::Ui, label: &str, pos: &mut Pos) {
    ui.horizontal(|ui| {
        ui.label(label);
        match pos {
            Pos::Geo { lon, lat } => {
                ui.add(egui::DragValue::new(lon).speed(0.1).range(-180.0..=180.0).suffix("° lon"));
                ui.add(egui::DragValue::new(lat).speed(0.1).range(-90.0..=90.0).suffix("° lat"));
            }
            Pos::Page { x, y } => {
                ui.add(egui::DragValue::new(x).speed(1.0).suffix(" x"));
                ui.add(egui::DragValue::new(y).speed(1.0).suffix(" y"));
            }
        }
    });
}

fn corner_combo(ui: &mut egui::Ui, id: &str, c: &mut Corner) {
    egui::ComboBox::from_id_salt(id).selected_text(c.label()).show_ui(ui, |ui| {
        for k in Corner::ALL {
            ui.selectable_value(c, k, k.label());
        }
    });
}

impl EcarteApp {
    fn panel_map(&mut self, ui: &mut egui::Ui) {
        let m = &mut self.doc.map;
        ui.heading("Projection");
        let before = m.proj;
        egui::ComboBox::from_id_salt("proj").selected_text(m.proj.label()).width(260.0).height(420.0).show_ui(ui, |ui| {
            for p in Projection::ALL {
                ui.selectable_value(&mut m.proj, p, p.label());
            }
        });
        if m.proj != before {
            // Le décalage de vue n'a de sens que dans la projection où il a été fait.
            m.pan = [0.0, 0.0];
            if m.proj.pans_by_offset() || before.pans_by_offset() {
                m.zoom = 1.0;
            }
        }
        if m.proj != before {
            // Un fond importé non calé est simplement posé dans le cadre : on le repose
            // dans la nouvelle projection au lieu de le reprojeter.
            if self.doc.map.image.as_ref().is_some_and(|i| i.points.len() < 2) {
                let view = View::new(&self.doc);
                if let Some(img) = self.doc.map.image.as_mut() {
                    img.fit_to_frame(&view);
                }
            }
        }
        let m = &mut self.doc.map;
        if m.proj == Projection::Bertin1953 {
            ui.small("Projection de Bertin (1953) : celle de nombreux fonds de carte du monde utilisés en classe. Elle est fixe : la vue se déplace sans tourner le globe.");
        }
        if m.proj.is_polar() && m.center_lat.abs() < 89.9 {
            m.center_lat = if m.center_lat >= 0.0 { 90.0 } else { -90.0 };
        }
        if m.proj != Projection::Bertin1953 { ui.horizontal(|ui| {
            ui.label(if m.proj.is_polar() { "Méridien" } else { "Centre" });
            ui.add(egui::DragValue::new(&mut m.center_lon).speed(0.5).range(-180.0..=180.0).suffix("° lon"));
            if m.proj.is_polar() {
                ui.selectable_value(&mut m.center_lat, 90.0, "Pôle Nord");
                ui.selectable_value(&mut m.center_lat, -90.0, "Pôle Sud");
            } else {
                ui.add(egui::DragValue::new(&mut m.center_lat).speed(0.5).range(-85.0..=85.0).suffix("° lat"));
            }
        }); }
        if m.proj.is_polar() {
            ui.small("Projection azimutale équidistante : le monde est un disque centré sur le pôle choisi.");
        }
        ui.horizontal(|ui| {
            ui.label("Zoom");
            ui.add(egui::Slider::new(&mut m.zoom, 0.3..=200.0).logarithmic(true));
        });
        if m.proj == Projection::LambertConic {
            ui.horizontal(|ui| {
                ui.label("Parallèles standard");
                ui.add(egui::DragValue::new(&mut m.std1).range(-85.0..=85.0).suffix("°"));
                ui.add(egui::DragValue::new(&mut m.std2).range(-85.0..=85.0).suffix("°"));
            });
        }
        ui.horizontal_wrapped(|ui| {
            let polar_lat = if m.center_lat >= 0.0 { 90.0 } else { -90.0 };
            if ui.button("Monde entier").clicked() {
                m.zoom = 1.0;
                m.pan = [0.0, 0.0];
                m.center_lon = 0.0;
                m.center_lat = if m.proj.is_polar() { polar_lat } else { 0.0 };
            }
            // Raccourcis régionaux : pour les projections à translation, on décale la vue
            // jusqu'au lieu au lieu de tourner la projection.
            for (name, zoom, lon, lat) in [("Europe", 4.5, 12.0, 52.0), ("France", 11.0, 2.5, 46.5)] {
                if ui.button(name).clicked() {
                    m.zoom = zoom;
                    if m.proj.pans_by_offset() {
                        let pr = crate::geo::Proj::new(crate::geo::Params { proj: m.proj, lon0: m.center_lon, lat0: polar_lat, std1: m.std1, std2: m.std2 });
                        let home = m.proj.home_xy().unwrap_or((0.0, 0.0));
                        if let Some((x, y)) = pr.forward(lon, lat, false) {
                            m.pan = [x - home.0, y - home.1];
                        }
                    } else {
                        m.center_lon = lon;
                        m.center_lat = lat;
                    }
                }
            }
        });
        ui.separator();
        ui.heading("Fond");
        rgba_edit(ui, "Océans", &mut m.ocean);
        rgba_edit(ui, "Terres", &mut m.land);
        ui.checkbox(&mut m.show_land, "Remplir les terres");
        rgba_edit(ui, "Frontières", &mut m.border);
        ui.add(egui::Slider::new(&mut m.border_width, 0.0..=4.0).text("épaisseur"));
        ui.checkbox(&mut m.country_labels, "Noms des pays");
        if m.country_labels {
            ui.add(egui::Slider::new(&mut m.country_label_size, 6.0..=30.0).text("taille"));
            ui.add(egui::Slider::new(&mut m.country_label_min_area, 0.0..=400.0).text("aire min (°²)"));
        }
        ui.horizontal(|ui| {
            ui.label(format!("{} pays coloriés", m.country_colors.len()));
            if ui.button("Tout effacer").clicked() {
                m.country_colors.clear();
            }
        });
        ui.separator();
        ui.heading("Capitales");
        let cs = &mut m.capitals;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut cs.mode, CapMode::Off, "Aucune");
            ui.selectable_value(&mut cs.mode, CapMode::Points, "Points");
            ui.selectable_value(&mut cs.mode, CapMode::PointsAndNames, "Points + noms");
        });
        if cs.mode != CapMode::Off {
            egui::ComboBox::from_id_salt("capshape").selected_text(cs.shape.label()).show_ui(ui, |ui| {
                for s in PointShape::ALL {
                    ui.selectable_value(&mut cs.shape, s, s.label());
                }
            });
            ui.add(egui::Slider::new(&mut cs.size, 2.0..=20.0).text("taille"));
            rgba_edit(ui, "Remplissage", &mut cs.fill);
            rgba_edit(ui, "Contour", &mut cs.outline);
            if cs.mode == CapMode::PointsAndNames {
                ui.add(egui::Slider::new(&mut cs.label_size, 6.0..=30.0).text("taille du nom"));
                rgba_edit(ui, "Couleur du nom", &mut cs.label_color);
            }
            ui.checkbox(&mut cs.only_colored, "Seulement les pays coloriés");
        }
        ui.separator();
        ui.heading("Graticule");
        let g = &mut m.graticule;
        ui.checkbox(&mut g.show, "Afficher le quadrillage");
        ui.add(egui::Slider::new(&mut g.step, 1.0..=90.0).text("pas (°)").step_by(1.0));
        rgba_edit(ui, "Couleur", &mut g.color);
        ui.add(egui::Slider::new(&mut g.width, 0.2..=4.0).text("épaisseur"));
        ui.checkbox(&mut g.dashed, "Pointillé");
        ui.checkbox(&mut g.labels, "Étiquettes de coordonnées");
        if g.labels {
            ui.add(egui::Slider::new(&mut g.label_size, 6.0..=30.0).text("taille"));
            rgba_edit(ui, "Couleur du texte", &mut g.label_color);
            ui.horizontal(|ui| {
                ui.checkbox(&mut g.sides[0], "Gauche");
                ui.checkbox(&mut g.sides[1], "Haut");
                ui.checkbox(&mut g.sides[2], "Droite");
                ui.checkbox(&mut g.sides[3], "Bas");
            });
        }
    }

    fn panel_page(&mut self, ui: &mut egui::Ui) {
        let d = &mut self.doc;
        ui.heading("Page");
        egui::ComboBox::from_id_salt("preset").selected_text("Formats prédéfinis").show_ui(ui, |ui| {
            for (n, w, h) in [
                ("A4 paysage", 1123.0, 794.0),
                ("A4 portrait", 794.0, 1123.0),
                ("A3 paysage", 1587.0, 1123.0),
                ("16:9 (1920×1080)", 1920.0, 1080.0),
                ("Carré (1200×1200)", 1200.0, 1200.0),
                ("Défaut (1600×1000)", 1600.0, 1000.0),
            ] {
                if ui.selectable_label(false, n).clicked() {
                    d.page.w = w;
                    d.page.h = h;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut d.page.w).range(200.0..=8000.0).suffix(" px"));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut d.page.h).range(200.0..=8000.0).suffix(" px"));
        });
        ui.label("Marges du cadre : gauche, haut, droite, bas");
        ui.horizontal(|ui| {
            for m in &mut d.page.margins {
                ui.add(egui::DragValue::new(m).range(0.0..=600.0));
            }
        });
        rgba_edit(ui, "Fond de page", &mut d.page.bg);
        egui::ComboBox::from_id_salt("font").selected_text(format!("Police : {}", d.page.font)).show_ui(ui, |ui| {
            for f in ["sans-serif", "serif", "monospace", "Arial", "DejaVu Sans", "Liberation Serif"] {
                ui.selectable_value(&mut d.page.font, f.to_string(), f);
            }
        });
        ui.label("(l'aperçu utilise une police fixe ; la police choisie s'applique à l'export)");
        ui.separator();
        ui.heading("Titre");
        ui.checkbox(&mut d.title.visible, "Afficher");
        ui.text_edit_singleline(&mut d.title.text);
        ui.add(egui::Slider::new(&mut d.title.size, 8.0..=120.0).text("taille"));
        ui.checkbox(&mut d.title.bold, "Gras");
        rgba_edit(ui, "Couleur", &mut d.title.color);
        ui.heading("Sous-titre");
        ui.checkbox(&mut d.subtitle.visible, "Afficher");
        ui.text_edit_singleline(&mut d.subtitle.text);
        ui.add(egui::Slider::new(&mut d.subtitle.size, 8.0..=80.0).text("taille"));
        rgba_edit(ui, "Couleur", &mut d.subtitle.color);
        ui.separator();
        ui.heading("Cadre");
        egui::ComboBox::from_id_salt("framestyle").selected_text(d.frame.style.label()).show_ui(ui, |ui| {
            for s in FrameStyle::ALL {
                ui.selectable_value(&mut d.frame.style, s, s.label());
            }
        });
        rgba_edit(ui, "Couleur", &mut d.frame.color);
        ui.add(egui::Slider::new(&mut d.frame.width, 0.5..=10.0).text("épaisseur"));
        ui.horizontal(|ui| {
            ui.checkbox(&mut d.frame.scale_bar, "Échelle");
            corner_combo(ui, "scc", &mut d.frame.scale_corner);
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut d.frame.north_arrow, "Nord");
            corner_combo(ui, "nac", &mut d.frame.north_corner);
        });
    }

    fn panel_items(&mut self, ui: &mut egui::Ui) {
        ui.heading("Éléments");
        let mut sel = self.selected;
        let mut del: Option<usize> = None;
        let mut swap: Option<(usize, usize)> = None;
        let n = self.doc.items.len();
        egui::ScrollArea::vertical().id_salt("items").max_height(170.0).show(ui, |ui| {
            for i in (0..n).rev() {
                let it = &mut self.doc.items[i];
                ui.horizontal(|ui| {
                    ui.checkbox(&mut it.visible, "");
                    if ui.selectable_label(sel == Some(it.id), &it.name).clicked() {
                        sel = Some(it.id);
                    }
                    if ui.small_button("^").clicked() && i + 1 < n {
                        swap = Some((i, i + 1));
                    }
                    if ui.small_button("v").clicked() && i > 0 {
                        swap = Some((i, i - 1));
                    }
                    if ui.small_button("x").clicked() {
                        del = Some(i);
                    }
                });
            }
        });
        self.selected = sel;
        if let Some((a, b)) = swap {
            self.doc.items.swap(a, b);
        }
        if let Some(i) = del {
            let id = self.doc.items[i].id;
            self.doc.items.remove(i);
            if self.selected == Some(id) {
                self.selected = None;
            }
        }
        if ui.button("Dupliquer").clicked() {
            self.duplicate_selected();
        }
        ui.separator();
        let Some(id) = self.selected else {
            ui.label("Aucun élément sélectionné.");
            return;
        };
        let Some(it) = self.doc.item_mut(id) else { return };
        ui.heading("Propriétés");
        ui.text_edit_singleline(&mut it.name);
        let is_text = matches!(it.kind, Kind::Text { .. });
        rgba_edit(ui, if is_text { "Couleur du texte" } else { "Contour" }, if is_text { &mut it.fill } else { &mut it.stroke });
        let flow = matches!(it.kind, Kind::Line { .. }) && it.head == ArrowHead::Flow;
        if !is_text && (!matches!(it.kind, Kind::Line { .. }) || flow) {
            rgba_edit(ui, if flow { "Corps de la flèche (transparent = couleur du contour)" } else { "Remplissage" }, &mut it.fill);
        }
        if matches!(it.kind, Kind::Circle { .. } | Kind::Rect { .. } | Kind::Polygon { .. }) {
            ui.horizontal(|ui| {
                ui.label("Motif");
                pattern_combo(ui, "itpat", &mut it.pattern);
            });
            ui.checkbox(&mut it.below, "Sous le fond importé (ses traits restent visibles)");
        }
        if !is_text {
            ui.add(egui::Slider::new(&mut it.width, 0.0..=20.0).text("épaisseur"));
            if !matches!(it.kind, Kind::Point { .. }) {
                let mut ls = it.line_style();
                ui.horizontal(|ui| {
                    ui.label("Trait");
                    line_style_combo(ui, "itline", &mut ls);
                });
                if ls != it.line_style() {
                    it.line = ls;
                    it.dashed = false;
                }
            }
        }
        match &mut it.kind {
            Kind::Text { pos, text, size, bold, italic, rot, halo, align } => {
                ui.add(egui::TextEdit::multiline(text).desired_rows(2));
                ui.add(egui::Slider::new(size, 6.0..=200.0).text("taille"));
                ui.add(egui::Slider::new(rot, -180.0..=180.0).text("rotation °"));
                ui.horizontal(|ui| {
                    ui.checkbox(bold, "Gras");
                    ui.checkbox(italic, "Italique");
                    ui.checkbox(halo, "Halo blanc");
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(align, HAlign::Left, "Gauche");
                    ui.selectable_value(align, HAlign::Center, "Centre");
                    ui.selectable_value(align, HAlign::Right, "Droite");
                });
                pos_edit(ui, "Position", pos);
            }
            Kind::Point { pos, radius, shape, label, label_size } => {
                egui::ComboBox::from_id_salt("shape").selected_text(shape.label()).show_ui(ui, |ui| {
                    for s in PointShape::ALL {
                        ui.selectable_value(shape, s, s.label());
                    }
                });
                ui.add(egui::Slider::new(radius, 2.0..=60.0).text("rayon"));
                ui.text_edit_singleline(label);
                ui.add(egui::Slider::new(label_size, 6.0..=60.0).text("taille étiquette"));
                pos_edit(ui, "Position", pos);
            }
            Kind::Circle { center, radius, unit } => {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(radius).speed(1.0).range(0.0..=40000.0));
                    ui.selectable_value(unit, RadiusUnit::Km, "km (géographique)");
                    ui.selectable_value(unit, RadiusUnit::Px, "px");
                });
                pos_edit(ui, "Centre", center);
            }
            Kind::Line { pts, arrow_start, arrow_end, geodesic } => {
                ui.horizontal(|ui| {
                    ui.checkbox(arrow_start, "Flèche début");
                    ui.checkbox(arrow_end, "Flèche fin");
                });
                ui.horizontal(|ui| {
                    ui.label("Pointe");
                    head_combo(ui, "ithead", &mut it.head);
                });
                if it.head == ArrowHead::Flow {
                    ui.small("Largeur du flux = 2,5 × l'épaisseur.");
                }
                ui.add_enabled(pts.len() >= 3, egui::Checkbox::new(&mut it.smooth, "Courbe lissée"))
                    .on_disabled_hover_text("Il faut au moins 3 points (outil Flèche courbe ou Polyligne).");
                ui.add_enabled(!it.smooth || pts.len() < 3, egui::Checkbox::new(geodesic, "Grand cercle (géodésique)"));
                for (i, p) in pts.iter_mut().enumerate() {
                    pos_edit(ui, &format!("Point {}", i + 1), p);
                }
            }
            Kind::Rect { a, b } => {
                pos_edit(ui, "Coin A", a);
                pos_edit(ui, "Coin B", b);
            }
            Kind::Polygon { pts, holes } => {
                if !holes.is_empty() || pts.len() > 40 {
                    ui.label(format!("{} sommets, {} trou(s)", pts.len(), holes.len()));
                } else {
                    for (i, p) in pts.iter_mut().enumerate() {
                        pos_edit(ui, &format!("Sommet {}", i + 1), p);
                    }
                }
            }
        }
    }

    fn panel_legend(&mut self, ui: &mut egui::Ui) {
        let doc = &mut self.doc;
        ui.heading("Légende");
        let lg = &mut doc.legend;
        ui.checkbox(&mut lg.visible, "Afficher");
        ui.text_edit_singleline(&mut lg.title);
        corner_combo(ui, "lgc", &mut lg.corner);
        ui.add(egui::Slider::new(&mut lg.size, 8.0..=40.0).text("taille"));
        let mut del = None;
        lg.patterns.resize(lg.entries.len(), Pattern::Solid);
        lg.syms.resize(lg.entries.len(), LegendSym::Area);
        let line_sym = |arrow: bool, head: ArrowHead| LegendSym::Line { style: LineStyle::Solid, width: 3.0, arrow, head };
        for (i, (c, t)) in lg.entries.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                color_btn(ui, c);
                let sym = &mut lg.syms[i];
                egui::ComboBox::from_id_salt(("lgsym", i)).selected_text(sym.label()).width(70.0).show_ui(ui, |ui| {
                    let cur = *sym;
                    for (q, lab) in [
                        (LegendSym::Area, "Surface"),
                        (line_sym(false, ArrowHead::Triangle), "Trait"),
                        (line_sym(true, ArrowHead::Triangle), "Flèche"),
                        (line_sym(true, ArrowHead::Flow), "Flux"),
                        (LegendSym::Point, "Point"),
                    ] {
                        if ui.selectable_label(cur.label() == q.label(), lab).clicked() {
                            *sym = q;
                        }
                    }
                });
                match sym {
                    LegendSym::Area => {
                        let p = &mut lg.patterns[i];
                        egui::ComboBox::from_id_salt(("lgpat", i)).selected_text(p.label()).width(110.0).show_ui(ui, |ui| {
                            for q in Pattern::ALL {
                                ui.selectable_value(p, q, q.label());
                            }
                        });
                    }
                    LegendSym::Line { style, .. } => line_style_combo(ui, &format!("lgls{i}"), style),
                    LegendSym::Point => {}
                }
                ui.add(egui::TextEdit::singleline(t).desired_width(130.0));
                if ui.small_button("x").clicked() {
                    del = Some(i);
                }
            });
        }
        if let Some(i) = del {
            lg.entries.remove(i);
            lg.patterns.remove(i);
            lg.syms.remove(i);
        }
        ui.horizontal(|ui| {
            if ui.button("+ Entrée").clicked() {
                lg.entries.push(([200, 60, 60, 255], "Nouvelle entrée".into()));
                lg.patterns.push(Pattern::Solid);
                lg.syms.push(LegendSym::Area);
            }
            if ui.button("Depuis la carte").on_hover_text("Ajoute les pays coloriés, les aplats, les traits et les flèches qui ne sont pas encore dans la légende").clicked() {
                let mut seen: Vec<(Rgba, Pattern)> = vec![];
                let m = &doc.map;
                let from_countries = m.country_colors.iter().map(|(iso, c)| (*c, m.country_patterns.get(iso).copied().unwrap_or_default()));
                let from_items = doc.items.iter().filter(|i| i.below && i.visible).map(|i| (i.fill, i.pattern));
                for k in from_countries.chain(from_items) {
                    if !seen.contains(&k) {
                        seen.push(k);
                    }
                }
                for (c, p) in seen {
                    if !lg.entries.iter().zip(&lg.patterns).zip(&lg.syms).any(|(((k, _), q), y)| *k == c && *q == p && *y == LegendSym::Area) {
                        lg.entries.push((c, "À nommer".into()));
                        lg.patterns.push(p);
                        lg.syms.push(LegendSym::Area);
                    }
                }
                for it in doc.items.iter().filter(|i| i.visible) {
                    let Kind::Line { arrow_start, arrow_end, .. } = &it.kind else { continue };
                    let arrow = *arrow_start || *arrow_end;
                    let c = if it.head == ArrowHead::Flow && arrow && it.fill[3] > 0 { it.fill } else { it.stroke };
                    let sym = LegendSym::Line { style: it.line_style(), width: it.width, arrow, head: if arrow { it.head } else { ArrowHead::Triangle } };
                    if !lg.entries.iter().zip(&lg.syms).any(|((k, _), y)| *k == c && *y == sym) {
                        lg.entries.push((c, it.name.clone()));
                        lg.patterns.push(Pattern::Solid);
                        lg.syms.push(sym);
                    }
                }
                lg.visible = true;
            }
        });
    }

    fn panel_export(&mut self, ui: &mut egui::Ui) {
        ui.heading("Exporter");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.fmt, Format::Png, "PNG");
            ui.selectable_value(&mut self.fmt, Format::Jpg, "JPG");
            ui.selectable_value(&mut self.fmt, Format::Svg, "SVG");
        });
        if self.fmt != Format::Svg {
            ui.add(egui::Slider::new(&mut self.dpi, 72.0..=600.0).text("dpi"));
            let k = self.dpi / 96.0;
            ui.label(format!("Image : {} × {} px", (self.doc.page.w * k) as u32, (self.doc.page.h * k) as u32));
        }
        if self.fmt == Format::Jpg {
            ui.add(egui::Slider::new(&mut self.jpg_quality, 40..=100).text("qualité"));
        }
        let busy = self.export_rx.is_some();
        if ui.add_enabled(!busy, egui::Button::new("Exporter…")).clicked() {
            self.start_export();
        }
        if busy {
            ui.label("Export en cours…");
        }
        ui.separator();
        ui.label("Le SVG est vectoriel et éditable (Inkscape, LibreOffice Draw). PNG/JPG sont rendus à partir du même SVG : aperçu et export sont identiques.");
    }
}

// ------------------------------------------------------------ Canevas

struct Xf {
    origin: Pos2,
    s: f32,
}
impl Xf {
    fn to_screen(&self, p: P) -> Pos2 {
        Pos2::new(self.origin.x + p[0] * self.s, self.origin.y + p[1] * self.s)
    }
    fn to_page(&self, p: Pos2) -> P {
        [(p.x - self.origin.x) / self.s, (p.y - self.origin.y) / self.s]
    }
}

type Textures = HashMap<(u64, bool), egui::TextureHandle>;

fn paint_cache(painter: &egui::Painter, canvas: Rect, xf: &Xf, cache: &[U], textures: &Textures) {
    let mut stack: Vec<egui::Painter> = Vec::new();
    let mut cur = painter.clone();
    for u in cache {
        match u {
            U::ClipBegin(r) => {
                stack.push(cur.clone());
                let rect = Rect::from_min_max(xf.to_screen([r[0], r[1]]), xf.to_screen([r[0] + r[2], r[1] + r[3]]));
                cur = painter.with_clip_rect(rect.intersect(canvas));
            }
            U::ClipEnd => {
                if let Some(p) = stack.pop() {
                    cur = p;
                }
            }
            U::Image { data, white, verts, uvs, idx, opacity } => {
                let Some(tex) = textures.get(&(data.key, *white)) else { continue };
                let a = (opacity * 255.0).round() as u8;
                let tint = Color32::from_rgba_premultiplied(a, a, a, a);
                let mut mesh = epaint::Mesh::with_texture(tex.id());
                for (v, uv) in verts.iter().zip(uvs) {
                    mesh.vertices.push(epaint::Vertex { pos: xf.to_screen(*v), uv: Pos2::new(uv[0], uv[1]), color: tint });
                }
                mesh.indices = idx.clone();
                cur.add(epaint::Shape::mesh(mesh));
            }
            U::Fill { verts, idx, color, bounds } => {
                let b = Rect::from_min_max(xf.to_screen([bounds[0], bounds[1]]), xf.to_screen([bounds[2], bounds[3]]));
                if !b.intersects(cur.clip_rect()) {
                    continue;
                }
                let mut mesh = epaint::Mesh::default();
                mesh.vertices.reserve(verts.len());
                for v in verts {
                    mesh.colored_vertex(xf.to_screen(*v), *color);
                }
                mesh.indices = idx.clone();
                cur.add(epaint::Shape::mesh(mesh));
            }
            U::Stroke { pts, closed, color, width, dashed } => {
                let mut v: Vec<Pos2> = pts.iter().map(|p| xf.to_screen(*p)).collect();
                let st = epaint::Stroke::new((width * xf.s).max(0.4), *color);
                if *dashed {
                    if *closed {
                        v.push(v[0]);
                    }
                    cur.extend(epaint::Shape::dashed_line(&v, st, (width * 4.0 + 2.0) * xf.s, (width * 3.0 + 2.0) * xf.s));
                } else if *closed {
                    cur.add(epaint::Shape::closed_line(v, st));
                } else {
                    cur.add(epaint::Shape::line(v, st));
                }
            }
            U::Circle { c, r, fill, stroke } => {
                let (cp, rr) = (xf.to_screen(*c), r * xf.s);
                if let Some(f) = fill {
                    cur.circle_filled(cp, rr, *f);
                }
                if let Some((col, w, _)) = stroke {
                    cur.circle_stroke(cp, rr, epaint::Stroke::new((w * xf.s).max(0.4), *col));
                }
            }
            U::Text { pos, text, size, color, align, rot, halo } => {
                let galley = cur.layout_no_wrap(text.clone(), FontId::proportional((size * xf.s).max(3.0)), *color);
                let sz = galley.size();
                let ox = match align {
                    HAlign::Left => 0.0,
                    HAlign::Center => -sz.x / 2.0,
                    HAlign::Right => -sz.x,
                };
                let oy = -sz.y / 2.0;
                let a = rot.to_radians();
                let (sn, cs) = a.sin_cos();
                let p0 = xf.to_screen(*pos) + Vec2::new(ox * cs - oy * sn, ox * sn + oy * cs);
                let draw = |off: Vec2, col: Color32, g: &Arc<egui::Galley>| {
                    let mut ts = epaint::TextShape::new(p0 + off, g.clone(), col);
                    ts.angle = a;
                    cur.add(ts);
                };
                if let Some(h) = halo {
                    let hg = cur.layout_no_wrap(text.clone(), FontId::proportional((size * xf.s).max(3.0)), *h);
                    let d = (size * xf.s * 0.09).max(0.8);
                    for off in [Vec2::new(d, 0.0), Vec2::new(-d, 0.0), Vec2::new(0.0, d), Vec2::new(0.0, -d)] {
                        draw(off, *h, &hg);
                    }
                }
                draw(Vec2::ZERO, *color, &galley);
            }
        }
    }
}

impl EcarteApp {
    fn canvas(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(avail);
        painter.rect_filled(avail, 0.0, Color32::from_gray(90));

        let (pw, ph) = (self.doc.page.w, self.doc.page.h);
        let s = ((avail.width() - 20.0) / pw).min((avail.height() - 20.0) / ph).max(0.05);
        let size = Vec2::new(pw * s, ph * s);
        let origin = avail.center() - size / 2.0;
        let xf = Xf { origin, s };
        let page_rect = Rect::from_min_size(origin, size);
        painter.rect_filled(page_rect.translate(Vec2::new(4.0, 4.0)), 0.0, Color32::from_black_alpha(80));

        if self.dirty {
            self.rebuild();
        }
        self.ensure_textures(&ctx);
        paint_cache(&painter, avail, &xf, &self.cache, &self.textures);

        let view = View::new(&self.doc);
        let hover = resp.hover_pos().map(|p| xf.to_page(p));
        if let Some(h) = hover {
            let geo = view.unproject(h).filter(|_| {
                let f = view.frame;
                h[0] >= f[0] && h[0] <= f[0] + f[2] && h[1] >= f[1] && h[1] <= f[1] + f[3]
            });
            let kmpp = view.km_per_px().map(|k| format!(" · {:.2} km/px", k)).unwrap_or_default();
            self.status = match geo {
                Some((lo, la)) => format!("{:.3}°{} {:.3}°{}{}", la.abs(), if la >= 0.0 { "N" } else { "S" }, lo.abs(), if lo >= 0.0 { "E" } else { "O" }, kmpp),
                None => format!("Zoom ×{:.2}{}", self.doc.map.zoom, kmpp),
            };
        }

        // zoom à la molette (ou au pincement), centré sur le curseur
        if resp.hovered() {
            let (dy, pinch) = ctx.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            let mut f = pinch as f64;
            if dy.abs() > 0.1 {
                f *= (dy as f64 * 0.0015).exp();
            }
            if (f - 1.0).abs() > 1e-6 {
                self.zoom_at(&view, f, hover);
            }
        }

        let tol = 7.0 / s;
        let pos_at = |p: Option<Pos2>| p.map(|p| xf.to_page(p));
        let pointer = pos_at(resp.interact_pointer_pos());
        let press = ctx.input(|i| i.pointer.press_origin()).map(|p| xf.to_page(p));
        let (sel_style, tool) = (self.style_for_new(), self.tool);

        // ------- début de glissement
        if resp.drag_started() {
            if tool == Tool::Crop && resp.dragged_by(egui::PointerButton::Primary) {
                self.crop_start = press.and_then(|p| self.doc.map.image.as_ref().and_then(|img| img.page_to_px(&view, p)));
            } else if resp.dragged_by(egui::PointerButton::Middle) || tool == Tool::Pan {
                self.drag = Drag::Pan;
            } else if let (Some(start), true) = (press, resp.dragged_by(egui::PointerButton::Primary)) {
                match tool {
                    Tool::Select => {
                        let hit_handle = self.selected.and_then(|id| self.doc.items.iter().find(|i| i.id == id)).and_then(|it| {
                            scene::handles(&view, it)
                                .into_iter()
                                .find(|(p, _)| (p[0] - start[0]).hypot(p[1] - start[1]) <= 9.0 / s)
                                .map(|(_, k)| (it.clone(), k))
                        });
                        if let Some((orig, kind)) = hit_handle {
                            self.drag = Drag::Handle { orig, kind };
                        } else {
                        let found = self.doc.items.iter().rev().filter(|i| i.visible).find(|it| {
                            scene::item_shape(&view, it).is_some_and(|sh| scene::hit(&sh, start, tol + it.width / 2.0, it.fill[3] > 0))
                        });
                        match found {
                            Some(it) => {
                                self.selected = Some(it.id);
                                self.drag = Drag::Move { orig: it.clone(), start };
                            }
                            None => {
                                self.selected = None;
                                self.drag = Drag::Pan;
                            }
                        }
                        }
                    }
                    Tool::Circle | Tool::Line | Tool::Arrow | Tool::Rect => {
                        let p0 = view.pos_from_page(start);
                        let (stroke, fill, w) = sel_style;
                        let (name, kind) = match tool {
                            Tool::Circle => ("Cercle", Kind::Circle { center: p0, radius: 0.0, unit: if matches!(p0, Pos::Geo { .. }) { RadiusUnit::Km } else { RadiusUnit::Px } }),
                            Tool::Line => ("Ligne", Kind::Line { pts: vec![p0, p0], arrow_start: false, arrow_end: false, geodesic: false }),
                            Tool::Arrow => ("Flèche", Kind::Line { pts: vec![p0, p0], arrow_start: false, arrow_end: true, geodesic: false }),
                            _ => ("Rectangle", Kind::Rect { a: p0, b: p0 }),
                        };
                        let fill = if matches!(tool, Tool::Line | Tool::Arrow) { [0, 0, 0, 0] } else { fill };
                        let id = self.doc.add_item(name, stroke, fill, w, kind);
                        self.apply_line_defaults(id, tool);
                        self.selected = Some(id);
                        self.drag = Drag::Create { id, start };
                    }
                    _ => {}
                }
            }
        }

        // ------- glissement en cours
        if resp.dragged() {
            match &self.drag {
                Drag::Pan => {
                    let d = resp.drag_delta() / s;
                    self.pan_by(&view, d.x, d.y);
                }
                Drag::Move { orig, start } => {
                    if let Some(cur) = pointer {
                        let moved = scene::moved(&view, orig, cur[0] - start[0], cur[1] - start[1]);
                        if let Some(it) = self.doc.item_mut(orig.id) {
                            it.kind = moved.kind;
                        }
                    }
                }
                Drag::Handle { orig, kind } => {
                    if let Some(cur) = pointer {
                        let n = scene::apply_handle(&view, orig, *kind, cur);
                        if let Some(it) = self.doc.item_mut(orig.id) {
                            it.kind = n.kind;
                        }
                    }
                }
                Drag::Create { id, .. } => {
                    if let Some(cur) = pointer {
                        let end = view.pos_from_page(cur);
                        let geo_cur = view.unproject(cur);
                        if let Some(it) = self.doc.item_mut(*id) {
                            match &mut it.kind {
                                Kind::Circle { center, radius, unit } => match (center, unit) {
                                    (Pos::Geo { lon, lat }, RadiusUnit::Km) => {
                                        if let Some(g) = geo_cur {
                                            *radius = haversine_km((*lon, *lat), g) as f32;
                                        }
                                    }
                                    (c, _) => {
                                        if let Some(cp) = view.pos_to_page(c) {
                                            *radius = ((cur[0] - cp[0]).powi(2) + (cur[1] - cp[1]).powi(2)).sqrt();
                                        }
                                    }
                                },
                                Kind::Line { pts, .. } => pts[1] = end,
                                Kind::Rect { b, .. } => *b = end,
                                _ => {}
                            }
                        }
                    }
                }
                Drag::None => {}
            }
        }

        if resp.drag_stopped() && tool == Tool::Crop {
            if let (Some(a), Some(img)) = (self.crop_start.take(), self.doc.map.image.as_mut()) {
                if let Some(b) = pointer.and_then(|p| img.page_to_px(&view, p)) {
                    let (w, h) = (img.w as f64, img.h as f64);
                    let r = [a.0.min(b.0) / w, a.1.min(b.1) / h, a.0.max(b.0) / w, a.1.max(b.1) / h].map(|v| v.clamp(0.0, 1.0) as f32);
                    if r[2] - r[0] > 0.01 && r[3] - r[1] > 0.01 {
                        img.crop = r;
                        self.status = "Fond recadré.".into();
                    }
                }
            }
            self.tool = Tool::Select;
        }
        if resp.drag_stopped() {
            if let Drag::Create { id, start } = self.drag {
                let moved_enough = pointer.map(|c| (c[0] - start[0]).hypot(c[1] - start[1]) > 3.0 / s * 1.0).unwrap_or(false);
                if !moved_enough {
                    self.doc.items.retain(|i| i.id != id);
                    self.selected = None;
                } else {
                    self.tab = Tab::Items;
                }
            }
            self.drag = Drag::None;
        }

        // ------- clics
        if resp.clicked() || resp.secondary_clicked() || resp.double_clicked() {
            if let Some(p) = pointer {
                let pos = view.pos_from_page(p);
                let (stroke, fill, w) = sel_style;
                match tool {
                    Tool::Select => {
                        if resp.clicked() {
                            let found = self.doc.items.iter().rev().filter(|i| i.visible).find(|it| {
                                scene::item_shape(&view, it).is_some_and(|sh| scene::hit(&sh, p, tol + it.width / 2.0, it.fill[3] > 0))
                            });
                            self.selected = found.map(|i| i.id);
                            if self.selected.is_some() {
                                self.tab = Tab::Items;
                            }
                        }
                    }
                    Tool::Text if resp.clicked() => {
                        let id = self.doc.add_item("Texte", [0, 0, 0, 0], [20, 20, 20, 255], 0.0, Kind::Text { pos, text: "Texte".into(), size: 28.0, bold: false, italic: false, rot: 0.0, halo: true, align: HAlign::Center });
                        self.selected = Some(id);
                        self.tab = Tab::Items;
                        self.tool = Tool::Select;
                    }
                    Tool::Point if resp.clicked() => {
                        let id = self.doc.add_item("Point", [255, 255, 255, 255], stroke, 1.5, Kind::Point { pos, radius: 7.0, shape: PointShape::Circle, label: String::new(), label_size: 16.0 });
                        self.selected = Some(id);
                        self.tab = Tab::Items;
                    }
                    Tool::Polyline | Tool::Polygon | Tool::CurveArrow => {
                        if resp.secondary_clicked() || resp.double_clicked() {
                            self.finish_draft(tool, stroke, fill, w);
                        } else if resp.clicked() {
                            let dup = self.draft.last().and_then(|l| view.pos_to_page(l)).is_some_and(|l| (l[0] - p[0]).hypot(l[1] - p[1]) < 2.0 / s);
                            if !dup {
                                self.draft.push(pos);
                            }
                        }
                    }
                    Tool::Capital if resp.clicked() => {
                        self.place_capital(&view, p);
                    }
                    Tool::Bucket if resp.clicked() || resp.secondary_clicked() => {
                        self.bucket_at(&view, p, resp.secondary_clicked());
                    }
                    Tool::Calib if resp.clicked() => {
                        self.place_calib_point(&view, p);
                    }
                    Tool::City if resp.double_clicked() => {
                        self.city_open = true;
                    }
                    Tool::Paint => {
                        if let Some((lo, la)) = view.unproject(p) {
                            if let Some(c) = self.data.base.country_at(lo, la) {
                                let iso = c.iso.clone();
                                let name = c.name_fr.clone();
                                if resp.secondary_clicked() {
                                    self.doc.map.country_colors.remove(&iso);
                                    self.doc.map.country_patterns.remove(&iso);
                                } else {
                                    self.doc.map.country_colors.insert(iso.clone(), self.paint_color);
                                    if self.paint_pattern == Pattern::Solid {
                                        self.doc.map.country_patterns.remove(&iso);
                                    } else {
                                        self.doc.map.country_patterns.insert(iso, self.paint_pattern);
                                    }
                                }
                                self.status = name;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // ------- clavier
        let (del, esc, enter, undo, redo, save, open) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Delete),
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Enter),
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                i.modifiers.command && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                i.modifiers.command && i.key_pressed(egui::Key::S),
                i.modifiers.command && i.key_pressed(egui::Key::O),
            )
        });
        let typing = ctx.egui_wants_keyboard_input();
        if !typing {
            // Flèches : déplacent l'élément sélectionné (Maj = ×10), sinon la carte.
            // + / - : zoom ; Origine (ou 0) : monde entier.
            let (arrows, zin, zout, home) = ctx.input(|i| {
                let step = if i.modifiers.shift { 10.0 } else { 1.0 };
                let mut d = [0.0f32; 2];
                if i.key_pressed(egui::Key::ArrowLeft) { d[0] -= step; }
                if i.key_pressed(egui::Key::ArrowRight) { d[0] += step; }
                if i.key_pressed(egui::Key::ArrowUp) { d[1] -= step; }
                if i.key_pressed(egui::Key::ArrowDown) { d[1] += step; }
                (
                    d,
                    !i.modifiers.command && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                    !i.modifiers.command && i.key_pressed(egui::Key::Minus),
                    i.key_pressed(egui::Key::Home) || (!i.modifiers.command && i.key_pressed(egui::Key::Num0)),
                )
            });
            if arrows != [0.0, 0.0] {
                if let Some(id) = self.selected {
                    if let Some(it) = self.doc.items.iter().find(|i| i.id == id).cloned() {
                        let moved = scene::moved(&view, &it, arrows[0], arrows[1]);
                        if let Some(it) = self.doc.item_mut(id) {
                            it.kind = moved.kind;
                        }
                    }
                } else {
                    self.pan_by(&view, -arrows[0] * 4.0, -arrows[1] * 4.0);
                }
            }
            if zin {
                self.zoom_at(&view, 1.25, None);
            }
            if zout {
                self.zoom_at(&view, 0.8, None);
            }
            if home {
                self.reset_view();
            }
            if del {
                self.delete_selected();
            }
            if undo {
                self.do_undo();
            }
            if redo {
                self.do_redo();
            }
            if enter && matches!(tool, Tool::Polyline | Tool::Polygon | Tool::CurveArrow) {
                let (stroke, fill, w) = sel_style;
                self.finish_draft(tool, stroke, fill, w);
            }
            let keys = [
                (egui::Key::S, Tool::Select),
                (egui::Key::H, Tool::Pan),
                (egui::Key::T, Tool::Text),
                (egui::Key::P, Tool::Point),
                (egui::Key::C, Tool::Circle),
                (egui::Key::L, Tool::Line),
                (egui::Key::A, Tool::Arrow),
                (egui::Key::F, Tool::CurveArrow),
                (egui::Key::R, Tool::Rect),
                (egui::Key::G, Tool::Polygon),
                (egui::Key::M, Tool::Capital),
                (egui::Key::V, Tool::City),
                (egui::Key::K, Tool::Paint),
                (egui::Key::B, Tool::Bucket),
            ];
            ctx.input(|i| {
                if !i.modifiers.command {
                    for (k, t) in keys {
                        if i.key_pressed(k) {
                            self.tool = t;
                            if t == Tool::City {
                                self.city_open = true;
                            }
                        }
                    }
                }
            });
        }
        if esc {
            self.draft.clear();
            self.calib_target = None;
            self.crop_start = None;
            self.tool = Tool::Select;
        }
        let (save_as, new, export, import, dup) = ctx.input(|i| {
            let c = i.modifiers.command;
            (
                c && i.modifiers.shift && i.key_pressed(egui::Key::S),
                c && i.key_pressed(egui::Key::N),
                c && i.key_pressed(egui::Key::E),
                c && i.key_pressed(egui::Key::I),
                c && i.key_pressed(egui::Key::D),
            )
        });
        if save_as {
            self.save(true);
        } else if save {
            self.save(false);
        }
        if open {
            self.request(Pending::Open(None));
        }
        if new {
            self.request(Pending::New);
        }
        if export {
            self.start_export();
        }
        if import {
            self.pick_base();
        }
        if dup && !typing {
            self.duplicate_selected();
        }

        // ------- fond importé : points de calage et rectangle de recadrage
        if let Some(img) = &self.doc.map.image {
            if self.tab == Tab::Fond || tool == Tool::Calib {
                let red = Color32::from_rgb(220, 30, 30);
                for (i, cp) in img.points.iter().enumerate() {
                    // position du pixel cliqué (croix) et position calée du lieu (rond)
                    if let Some(q) = view.project(cp.lon, cp.lat, false) {
                        let c = xf.to_screen(q);
                        painter.circle_stroke(c, 6.0, epaint::Stroke::new(2.0, red));
                        painter.text(c + Vec2::new(8.0, -8.0), Align2::LEFT_BOTTOM, format!("{} {}", i + 1, cp.name), FontId::proportional(13.0), red);
                    }
                }
            }
            if let (Tool::Crop, Some(a), Some(h)) = (tool, self.crop_start, resp.hover_pos()) {
                if let Some(pa) = img.px_to_page(&view, a.0, a.1) {
                    let r = Rect::from_two_pos(xf.to_screen(pa), h);
                    painter.rect_stroke(r, 0.0, epaint::Stroke::new(2.0, Color32::from_rgb(40, 120, 255)), epaint::StrokeKind::Middle);
                }
            }
        }

        // ------- surcouches : sélection et brouillon
        if let Some(it) = self.selected.and_then(|id| self.doc.items.iter().find(|i| i.id == id)) {
            if let Some(sh) = scene::item_shape(&view, it) {
                let b = scene::shape_bounds(&sh);
                let r = Rect::from_min_max(xf.to_screen([b[0], b[1]]), xf.to_screen([b[2], b[3]])).expand(5.0);
                let st = epaint::Stroke::new(1.5, Color32::from_rgb(40, 120, 255));
                painter.extend(epaint::Shape::dashed_line(&[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()], st, 5.0, 4.0));
                for (hp, _) in scene::handles(&view, it) {
                    let hr = Rect::from_center_size(xf.to_screen(hp), Vec2::splat(9.0));
                    painter.rect_filled(hr, 1.0, Color32::WHITE);
                    painter.rect_stroke(hr, 1.0, epaint::Stroke::new(1.5, Color32::from_rgb(40, 120, 255)), epaint::StrokeKind::Inside);
                }
            }
        }
        if !self.draft.is_empty() {
            let mut pts: Vec<Pos2> = self.draft.iter().filter_map(|p| view.pos_to_page(p)).map(|p| xf.to_screen(p)).collect();
            if let Some(h) = resp.hover_pos() {
                pts.push(h);
            }
            painter.add(epaint::Shape::line(pts.clone(), epaint::Stroke::new(2.0, Color32::from_rgb(40, 120, 255))));
            for p in &pts {
                painter.circle_filled(*p, 3.0, Color32::from_rgb(40, 120, 255));
            }
        }
        if tool == Tool::Paint || tool == Tool::Bucket {
            if let Some(h) = resp.hover_pos() {
                painter.circle_filled(h + Vec2::new(14.0, 14.0), 7.0, c32(self.paint_color));
            }
        }
        self.apply_cursor(&ctx, &view, tool, hover, s, resp.hovered());
        painter.text(avail.right_bottom() - Vec2::new(8.0, 6.0), Align2::RIGHT_BOTTOM, "", FontId::default(), Color32::WHITE);
    }

    fn finish_draft(&mut self, tool: Tool, stroke: Rgba, fill: Rgba, w: f32) {
        let pts = std::mem::take(&mut self.draft);
        let need = if tool == Tool::Polygon { 3 } else { 2 };
        if pts.len() < need {
            return;
        }
        let id = if tool == Tool::Polygon {
            self.doc.add_item("Polygone", stroke, fill, w, Kind::Polygon { pts, holes: vec![] })
        } else if tool == Tool::CurveArrow {
            self.doc.add_item("Flèche courbe", stroke, [0, 0, 0, 0], w, Kind::Line { pts, arrow_start: false, arrow_end: true, geodesic: false })
        } else {
            self.doc.add_item("Polyligne", stroke, [0, 0, 0, 0], w, Kind::Line { pts, arrow_start: false, arrow_end: false, geodesic: false })
        };
        self.apply_line_defaults(id, tool);
        self.selected = Some(id);
        self.tab = Tab::Items;
    }
}

// ------------------------------------------------------------ eframe

impl eframe::App for EcarteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if let Some(rx) = &self.export_rx {
            if let Ok(r) = rx.try_recv() {
                self.status = match r {
                    Ok(m) => m,
                    Err(e) => format!("Échec de l'export : {e}"),
                };
                self.export_rx = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }

        self.poll_data(&ctx);
        self.poll_updates(&ctx);
        self.handle_drops(&ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.modified() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(Pending::Quit);
        }
        {
            let name = self.path.as_ref().and_then(|p| p.file_name()).and_then(|s| s.to_str()).unwrap_or("sans titre");
            let title = format!("{}{name} — E-cart-é", if self.modified() { "• " } else { "" });
            if ctx.input(|i| i.viewport().title.as_deref() != Some(title.as_str())) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
            }
        }

        egui::Panel::top("menu").show_inside(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("Fichier", |ui| {
                    if ui.button("Nouveau  Ctrl+N").clicked() {
                        self.request(Pending::New);
                    }
                    if ui.button("Ouvrir…  Ctrl+O").clicked() {
                        self.request(Pending::Open(None));
                    }
                    if ui.button("Enregistrer  Ctrl+S").clicked() {
                        self.save(false);
                    }
                    if ui.button("Enregistrer sous…  Ctrl+Maj+S").clicked() {
                        self.save(true);
                    }
                    ui.separator();
                    if ui.button("Importer un fond de carte…  Ctrl+I").clicked() {
                        self.pick_base();
                    }
                    ui.separator();
                    for (f, n) in [(Format::Png, "Exporter en PNG…"), (Format::Jpg, "Exporter en JPG…"), (Format::Svg, "Exporter en SVG…")] {
                        if ui.button(n).clicked() {
                            self.fmt = f;
                            self.start_export();
                        }
                    }
                    ui.separator();
                    if ui.button("Quitter").clicked() {
                        self.request(Pending::Quit);
                        if self.allow_close {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                });
                ui.menu_button("Édition", |ui| {
                    if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Annuler  Ctrl+Z")).clicked() {
                        self.do_undo();
                    }
                    if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Rétablir  Ctrl+Y")).clicked() {
                        self.do_redo();
                    }
                    ui.separator();
                    if ui.button("Dupliquer  Ctrl+D").clicked() {
                        self.duplicate_selected();
                    }
                    if ui.button("Supprimer  Suppr").clicked() {
                        self.delete_selected();
                    }
                    ui.separator();
                    if ui.button("Placer une ville…  V").clicked() {
                        self.tool = Tool::City;
                        self.city_open = true;
                    }
                });
                ui.menu_button("Aide", |ui| {
                    ui.label("E-cart-é — cartes thématiques");
                    ui.label("Molette : zoom vers le curseur · outil ✋, clic milieu ou glisser dans le vide : déplacer");
                    ui.label("Flèches : déplacer la carte (ou l'élément sélectionné, Maj = ×10) · + / - : zoom · Origine : monde entier");
                    ui.label("Glisser un fichier sur la fenêtre : ouvrir une carte ou importer un fond");
                    ui.label("Polygone/polyligne : double-clic ou Entrée pour finir");
                    ui.label("Données : Natural Earth (domaine public)");
                    ui.separator();
                    ui.label(format!("Version : {}", update::CURRENT));
                    if ui.button("Rechercher des mises à jour").clicked() {
                        self.check_updates(true);
                        ui.close();
                    }
                    if ui.checkbox(&mut self.settings.check_updates, "Vérifier au démarrage").changed() {
                        self.settings.save();
                    }
                    ui.separator();
                    if ui.button("Ouvrir les logs").clicked() {
                        let p = logs::path();
                        logs::info("ouverture du journal demandée");
                        self.status = match logs::open_in_viewer(&p) {
                            Ok(()) => format!("Logs : {}", p.display()),
                            Err(e) => format!("Logs : {e}"),
                        };
                        ui.close();
                    }
                    ui.label(format!("{}", logs::path().display()));
                });
            });
        });

        egui::Panel::bottom("status").show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = self.path.as_ref().and_then(|p| p.file_name()).and_then(|s| s.to_str()).unwrap_or("sans titre");
                    ui.label(if self.modified() { format!("{name} (modifié)") } else { name.to_string() });
                    ui.separator();
                    ui.label(format!("{} · zoom ×{:.1}", self.doc.map.proj.label(), self.doc.map.zoom));
                });
            });
        });

        egui::Panel::left("tools").resizable(true).default_size(112.0).size_range(64.0..=300.0).show_inside(ui, |ui| {
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    for (t, _, tip) in Tool::ALL.iter() {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        let sel = self.tool == *t;
                        let bg = if sel {
                            Color32::from_rgb(40, 100, 200)
                        } else if resp.hovered() {
                            Color32::from_gray(75)
                        } else {
                            Color32::from_gray(52)
                        };
                        ui.painter().rect_filled(rect, 4.0, bg);
                        draw_tool_icon(ui.painter(), rect.shrink(7.0), *t, Color32::WHITE);
                        if resp.on_hover_text(*tip).clicked() {
                            self.tool = *t;
                            self.draft.clear();
                            if *t == Tool::City {
                                self.city_open = true;
                            }
                        }
                    }
                });
                ui.separator();
                ui.label("Style");
                ui.horizontal_wrapped(|ui| {
                    color_btn(ui, &mut self.cur_stroke).on_hover_text("Contour");
                    color_btn(ui, &mut self.cur_fill).on_hover_text("Remplissage");
                });
                ui.add(egui::DragValue::new(&mut self.cur_width).range(0.5..=20.0).speed(0.1).prefix("trait "));
                if matches!(self.tool, Tool::Line | Tool::Arrow | Tool::Polyline | Tool::CurveArrow | Tool::Circle | Tool::Rect | Tool::Polygon) {
                    line_style_combo(ui, "curline", &mut self.cur_line);
                }
                if matches!(self.tool, Tool::Arrow | Tool::CurveArrow) {
                    head_combo(ui, "curhead", &mut self.cur_head);
                }
                if self.tool == Tool::Capital {
                    ui.checkbox(&mut self.cap_with_name, "Avec le nom");
                }
                if self.tool == Tool::City {
                    ui.checkbox(&mut self.city_with_name, "Avec le nom");
                    if ui.button("Choisir une ville…").clicked() {
                        self.city_open = true;
                    }
                }
                if self.tool == Tool::Paint || self.tool == Tool::Bucket {
                    ui.label(if self.tool == Tool::Paint { "Couleur du pays" } else { "Couleur de l'aplat" });
                    color_btn(ui, &mut self.paint_color);
                    pattern_combo(ui, "paintpat", &mut self.paint_pattern);
                }
                if self.tool == Tool::Bucket {
                    if self.doc.map.image.as_ref().is_some_and(|i| i.points.len() < 2) {
                        ui.small("Fond non calé : calez-le (2 villes) pour des aplats justes.")
                            .on_hover_text("Les aplats sont enregistrés en coordonnées géographiques : ils suivent la carte quand on zoome ou change de projection.");
                    }
                    ui.label("Refermer");
                    ui.add(egui::DragValue::new(&mut self.fill_gap).range(0..=6).suffix(" px"))
                        .on_hover_text("Augmentez si l'aplat « fuit » par une coupure d'un trait (frontière en pointillés…)");
                }
            });
        });

        egui::Panel::right("props").resizable(true).default_size(310.0).size_range(200.0..=700.0).show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (t, n) in [(Tab::Map, "Carte"), (Tab::Page, "Page"), (Tab::Items, "Éléments"), (Tab::Legend, "Légende"), (Tab::Fond, "Fond importé"), (Tab::Data, "Données"), (Tab::Export, "Export")] {
                    ui.selectable_value(&mut self.tab, t, n);
                }
            });
            ui.separator();
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                Tab::Map => self.panel_map(ui),
                Tab::Page => self.panel_page(ui),
                Tab::Items => self.panel_items(ui),
                Tab::Legend => self.panel_legend(ui),
                Tab::Fond => self.panel_fond(ui),
                Tab::Data => self.panel_data(ui),
                Tab::Export => self.panel_export(ui),
            });
        });

        egui::CentralPanel::default().show_inside(ui, |ui| self.canvas(ui));
        self.city_window(&ctx);
        self.update_popup(&ctx);
        self.confirm_window(&ctx);

        // suivi des modifications -> annuler/rétablir groupé + reconstruction du cache
        if self.doc != self.snapshot {
            if self.pending_undo.is_none() {
                self.pending_undo = Some(self.snapshot.clone());
            }
            self.snapshot = self.doc.clone();
            self.dirty = true;
        }
        if self.pending_undo.is_some() && !ctx.input(|i| i.pointer.any_down()) {
            if let Some(p) = self.pending_undo.take() {
                self.undo.push(p);
                if self.undo.len() > 100 {
                    self.undo.remove(0);
                }
                self.redo.clear();
            }
        }
        if self.dirty {
            ctx.request_repaint();
        }
    }
}

#[allow(dead_code)]
fn _unused(_: &mut bool) {}

// ------------------------------------------------------------ Données hors ligne / synchronisation

impl EcarteApp {
    /// Identifiants nécessaires au document courant.
    fn needed_ids(&self) -> Vec<String> {
        let mut v = vec![self.doc.map.base.clone()];
        v.extend(self.doc.map.layers.iter().filter(|l| l.enabled).map(|l| l.id.clone()));
        v
    }

    /// (Re)construit `self.data` depuis les données intégrées / en cache. Ne touche jamais au réseau.
    fn refresh_data(&mut self) {
        let ids = self.needed_ids();
        let mut layers = HashMap::new();
        let mut base: Option<Arc<World>> = None;
        for id in &ids {
            let w = match self.loaded.get(id) {
                Some(w) => Some(w.clone()),
                None => data::load(id).map(|w| {
                    let w = Arc::new(w);
                    self.loaded.insert(id.clone(), w.clone());
                    w
                }),
            };
            match (w, data::find(id).map(|d| d.kind)) {
                (Some(w), Some(DsKind::Base)) => base = Some(w),
                (Some(w), _) => {
                    layers.insert(id.clone(), w);
                }
                (None, Some(DsKind::Base)) => self.status = format!("« {id} » indisponible hors ligne : fond intégré utilisé"),
                _ => {}
            }
        }
        let base = base.unwrap_or_else(|| {
            self.loaded
                .entry("countries_110m".into())
                .or_insert_with(|| Arc::new(data::load("countries_110m").unwrap_or_default()))
                .clone()
        });
        self.data = Arc::new(Data { base, layers, capitals: self.data.capitals.clone() });
        self.data_key = ids.join("|");
        self.dirty = true;
    }

    fn start_sync(&mut self, ids: Vec<&'static str>) {
        if self.sync_rx.is_some() || ids.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.sync_rx = Some(rx);
        self.status = "Synchronisation des cartes…".into();
        std::thread::spawn(move || {
            for id in ids {
                if let Some(d) = data::find(id) {
                    let _ = tx.send(SyncMsg::Item(id.to_string(), data::sync_one(d)));
                }
            }
            let _ = tx.send(SyncMsg::Done);
        });
    }

    fn cached_ids() -> Vec<&'static str> {
        data::CATALOG
            .iter()
            .filter(|d| d.embedded.is_none() && data::availability(d) == Availability::Cached)
            .map(|d| d.id)
            .collect()
    }

    fn poll_data(&mut self, ctx: &egui::Context) {
        if self.data_key.is_empty() {
            self.refresh_data();
            if self.settings.check_updates {
                self.check_updates(false);
            }
            if self.settings.auto_sync {
                let ids = Self::cached_ids();
                self.start_sync(ids);
            }
        } else if self.needed_ids().join("|") != self.data_key {
            self.refresh_data();
        }
        let mut done = false;
        let mut reload = false;
        let mut msgs = Vec::new();
        if let Some(rx) = &self.sync_rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        for m in msgs {
            match m {
                SyncMsg::Item(id, out) => {
                    let txt = match &out {
                        SyncOutcome::Downloaded => "mis à jour".to_string(),
                        SyncOutcome::UpToDate => "déjà à jour".to_string(),
                        SyncOutcome::Offline(_) => "hors ligne (cache conservé)".to_string(),
                        SyncOutcome::Failed(e) => format!("échec : {e}"),
                    };
                    if out == SyncOutcome::Downloaded {
                        self.loaded.remove(&id);
                        reload = true;
                    }
                    logs::info(&format!("sync {id} : {txt}"));
                    self.sync_log.push(format!("{id} : {txt}"));
                }
                SyncMsg::Done => done = true,
            }
        }
        if reload {
            self.refresh_data();
        }
        if done {
            self.sync_rx = None;
            self.status = self.sync_log.last().cloned().unwrap_or_else(|| "Synchronisation terminée".into());
            self.sync_log.truncate(40);
        }
    }

    fn panel_data(&mut self, ui: &mut egui::Ui) {
        ui.heading("Cartes et données");
        ui.label("Les cartes « intégré » fonctionnent toujours sans connexion. Les autres sont téléchargées une fois, puis utilisables hors ligne.");
        ui.separator();
        let busy = self.sync_rx.is_some();
        ui.label("Fond de carte :");
        let base_now = self.doc.map.base.clone();
        let mut want: Option<&'static str> = None;
        let mut dl: Vec<&'static str> = vec![];
        for d in data::CATALOG {
            let av = data::availability(d);
            if d.kind == DsKind::Base {
                ui.horizontal(|ui| {
                    if ui.add_enabled(av != Availability::Missing, egui::RadioButton::new(base_now == d.id, d.label)).clicked() {
                        want = Some(d.id);
                    }
                    status_and_button(ui, d, av, busy, &mut dl);
                });
            }
        }
        if let Some(id) = want {
            self.doc.map.base = id.into();
        }
        ui.separator();
        ui.label("Couches :");
        for ls in &mut self.doc.map.layers {
            let Some(d) = data::find(&ls.id) else { continue };
            let av = data::availability(d);
            ui.horizontal(|ui| {
                ui.add_enabled(av != Availability::Missing, egui::Checkbox::new(&mut ls.enabled, d.label));
                status_and_button(ui, d, av, busy, &mut dl);
            });
            if ls.enabled {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    color_btn(ui, &mut ls.stroke);
                    color_btn(ui, &mut ls.fill);
                    ui.add(egui::Slider::new(&mut ls.width, 0.0..=4.0).text("trait"));
                });
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new("Synchroniser (mises à jour)")).clicked() {
                dl.extend(Self::cached_ids());
            }
            if busy {
                ui.spinner();
            }
        });
        if ui.checkbox(&mut self.settings.auto_sync, "Vérifier les mises à jour au démarrage (si en ligne)").changed() {
            self.settings.save();
        }
        ui.label(format!("Cache local : {}", data::cache_dir().display()));
        for l in self.sync_log.iter().rev().take(6) {
            ui.small(l);
        }
        dl.dedup();
        if !dl.is_empty() {
            self.start_sync(dl);
        }
    }
}

fn status_and_button(ui: &mut egui::Ui, d: &'static data::Dataset, av: Availability, busy: bool, dl: &mut Vec<&'static str>) {
    match av {
        Availability::Embedded => {
            ui.weak("intégré");
        }
        Availability::Cached => {
            ui.weak("en cache");
        }
        Availability::Missing => {
            let mo = (d.approx_kb as f32 / 1024.0 * 10.0).ceil() / 10.0;
            if ui.add_enabled(!busy, egui::Button::new(format!("Télécharger ({mo} Mo)"))).clicked() {
                dl.push(d.id);
            }
        }
    }
}

/// Icônes d'outils dessinées en vectoriel (aucune dépendance aux glyphes de la police).
fn draw_tool_icon(p: &egui::Painter, r: Rect, tool: Tool, c: Color32) {
    let st = epaint::Stroke::new(1.8, c);
    let add = |s: epaint::Shape| {
        p.add(s);
    };
    let pt = |x: f32, y: f32| Pos2::new(r.left() + x * r.width(), r.top() + y * r.height());
    match tool {
        Tool::Select => add(epaint::Shape::convex_polygon(
            vec![pt(0.1, 0.0), pt(0.1, 0.9), pt(0.35, 0.68), pt(0.55, 1.0), pt(0.7, 0.9), pt(0.5, 0.6), pt(0.85, 0.55)],
            c,
            epaint::Stroke::NONE,
        )),
        Tool::Pan => {
            p.line_segment([pt(0.5, 0.0), pt(0.5, 1.0)], st);
            p.line_segment([pt(0.0, 0.5), pt(1.0, 0.5)], st);
            for (a, b, d) in [
                (pt(0.5, 0.0), Vec2::new(-0.2, 0.2), Vec2::new(0.2, 0.2)),
                (pt(0.5, 1.0), Vec2::new(-0.2, -0.2), Vec2::new(0.2, -0.2)),
                (pt(0.0, 0.5), Vec2::new(0.2, -0.2), Vec2::new(0.2, 0.2)),
                (pt(1.0, 0.5), Vec2::new(-0.2, -0.2), Vec2::new(-0.2, 0.2)),
            ] {
                let s = r.width();
                add(epaint::Shape::convex_polygon(vec![a, a + b * s, a + d * s], c, epaint::Stroke::NONE));
            }
        }
        Tool::Text => {
            p.line_segment([pt(0.05, 0.05), pt(0.95, 0.05)], st);
            p.line_segment([pt(0.5, 0.05), pt(0.5, 0.95)], st);
            p.line_segment([pt(0.3, 0.95), pt(0.7, 0.95)], st);
        }
        Tool::Point => {
            p.circle_filled(r.center(), r.width() * 0.32, c);
        }
        Tool::Circle => {
            p.circle_stroke(r.center(), r.width() * 0.48, st);
        }
        Tool::Line => {
            p.line_segment([pt(0.05, 0.95), pt(0.95, 0.05)], st);
        }
        Tool::Arrow => {
            p.line_segment([pt(0.0, 1.0), pt(0.8, 0.2)], st);
            add(epaint::Shape::convex_polygon(vec![pt(1.0, 0.0), pt(0.62, 0.12), pt(0.88, 0.38)], c, epaint::Stroke::NONE));
        }
        Tool::CurveArrow => {
            add(epaint::Shape::line((0..=12).map(|i| { let t = i as f32 / 12.0; pt(0.05 + 0.65 * t, 0.95 - 0.75 * t + 0.35 * (t * std::f32::consts::PI).sin()) }).collect(), st));
            add(epaint::Shape::convex_polygon(vec![pt(1.0, 0.05), pt(0.62, 0.12), pt(0.88, 0.42)], c, epaint::Stroke::NONE));
        }
        Tool::Polyline => add(epaint::Shape::line(vec![pt(0.0, 0.9), pt(0.3, 0.2), pt(0.6, 0.8), pt(1.0, 0.1)], st)),
        Tool::Rect => {
            p.rect_stroke(r.shrink(1.0), 1.0, st, epaint::StrokeKind::Inside);
        }
        Tool::Polygon => add(epaint::Shape::closed_line(vec![pt(0.5, 0.0), pt(1.0, 0.38), pt(0.82, 1.0), pt(0.18, 1.0), pt(0.0, 0.38)], st)),
        Tool::Capital => {
            let star: Vec<Pos2> = (0..10)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let rr = if i % 2 == 0 { 0.5 } else { 0.22 };
                    pt(0.5 + rr * a.cos(), 0.5 + rr * a.sin())
                })
                .collect();
            add(epaint::Shape::closed_line(star, st));
            p.circle_filled(r.center(), r.width() * 0.1, c);
        }
        Tool::City => {
            p.circle_stroke(r.center(), r.width() * 0.36, st);
            p.line_segment([pt(0.5, 0.02), pt(0.5, 0.24)], st);
            p.line_segment([pt(0.5, 0.76), pt(0.5, 0.98)], st);
            p.line_segment([pt(0.02, 0.5), pt(0.24, 0.5)], st);
            p.line_segment([pt(0.76, 0.5), pt(0.98, 0.5)], st);
            p.circle_filled(r.center(), r.width() * 0.09, c);
        }
        Tool::Bucket => {
            // seau incliné + goutte
            add(epaint::Shape::convex_polygon(vec![pt(0.15, 0.35), pt(0.55, 0.05), pt(0.9, 0.5), pt(0.5, 0.8)], Color32::TRANSPARENT, st));
            p.circle_filled(pt(0.85, 0.85), r.width() * 0.12, c);
        }
        Tool::Calib | Tool::Crop => {
            p.rect_stroke(r.shrink(2.0), 0.0, st, epaint::StrokeKind::Inside);
        }
        Tool::Paint => {
            p.line_segment([pt(0.95, 0.05), pt(0.45, 0.55)], epaint::Stroke::new(3.0, c));
            add(epaint::Shape::convex_polygon(vec![pt(0.5, 0.45), pt(0.6, 0.6), pt(0.1, 0.98), pt(0.02, 0.88)], c, epaint::Stroke::NONE));
        }
    };
}

impl EcarteApp {
    /// Outil « Aplat » : clic dans une zone fermée du fond importé -> polygone coloré posé
    /// sous le fond (ses traits restent visibles). Clic sur un aplat existant : nouvelle
    /// couleur ou nouveau motif ; clic droit : effacer.
    fn bucket_at(&mut self, view: &View, p: P, erase: bool) {
        let hit = self
            .doc
            .items
            .iter()
            .rev()
            .find(|it| it.visible && it.below && scene::polygon_contains(view, it, p))
            .map(|it| it.id);
        if let Some(id) = hit {
            if erase {
                self.doc.items.retain(|i| i.id != id);
                if self.selected == Some(id) {
                    self.selected = None;
                }
                self.status = "Aplat effacé".into();
            } else if let Some(it) = self.doc.item_mut(id) {
                it.fill = self.paint_color;
                it.pattern = self.paint_pattern;
                self.status = "Aplat recoloré".into();
            }
            return;
        }
        if erase {
            return;
        }
        let Some(img) = self.doc.map.image.as_ref().filter(|i| i.visible) else {
            self.status = "Importez d'abord un fond de carte (Ctrl+I) : l'outil aplat remplit ses zones fermées.".into();
            return;
        };
        let Some((u, v)) = img.page_to_px(view, p) else { return };
        if img.px_to_geo(u, v).is_none() {
            self.status = "Cet endroit est hors du globe pour le calage actuel : calez d'abord le fond (onglet Fond importé, 2 villes).".into();
            return;
        }
        let t = std::time::Instant::now();
        let Some(rings) = crate::basemap::region_at(img, u, v, self.fill_gap) else {
            self.status = "Pas de zone fermée à cet endroit.".into();
            return;
        };
        let (outer, holes) = crate::basemap::region_geo(img, &rings);
        let to_pos = |r: Vec<(f64, f64)>| -> Vec<Pos> { r.into_iter().map(|(lon, lat)| Pos::Geo { lon, lat }).collect() };
        if outer.is_none() && holes.is_empty() {
            self.status = "Zone hors de la carte.".into();
            return;
        }
        // extérieur vide = tout le globe sauf les trous (océan d'un fond sans contour du monde)
        let pts = outer.map(to_pos).unwrap_or_default();
        let holes: Vec<Vec<Pos>> = holes.into_iter().map(to_pos).collect();
        let id = self.doc.add_item("Aplat", [0, 0, 0, 0], self.paint_color, 0.0, Kind::Polygon { pts, holes });
        // Les aplats restent sous les autres éléments (textes, points…).
        if let Some(i) = self.doc.items.iter().position(|i| i.id == id) {
            let mut item = self.doc.items.remove(i);
            item.pattern = self.paint_pattern;
            item.below = true;
            let at = self.doc.items.iter().position(|i| !i.below).unwrap_or(self.doc.items.len());
            self.doc.items.insert(at, item);
        }
        let n: usize = rings.iter().map(|r| r.len()).sum();
        self.status = format!("Aplat ajouté ({n} sommets, {} ms). Fuite ? Annulez (Ctrl+Z) et augmentez « Refermer les traits ».", t.elapsed().as_millis());
        logs::info(&format!("aplat : {n} sommets"));
    }

    /// Outil « Capitale » : clic sur un pays -> point (et nom) à sa capitale, modifiable ensuite.
    fn place_capital(&mut self, view: &View, p: P) {
        let Some((lo, la)) = view.unproject(p) else { return };
        let Some(country) = self.data.base.country_at(lo, la) else {
            self.status = "Cliquez à l'intérieur d'un pays.".into();
            return;
        };
        let (iso, cname) = (country.iso.clone(), country.name_fr.clone());
        let cap = self
            .data
            .capitals
            .iter()
            .filter(|c| c.iso == iso)
            .min_by_key(|c| c.alt as u8)
            .cloned();
        let Some(cap) = cap else {
            self.status = format!("Aucune capitale connue pour {cname}.");
            return;
        };
        let label = if self.cap_with_name { cap.name_fr.clone() } else { String::new() };
        let id = self.doc.add_item(
            "Capitale",
            [255, 255, 255, 255],
            self.cur_stroke,
            1.5,
            Kind::Point { pos: Pos::Geo { lon: cap.lon, lat: cap.lat }, radius: 6.0, shape: PointShape::Circle, label, label_size: 16.0 },
        );
        if let Some(it) = self.doc.item_mut(id) {
            it.name = format!("Capitale : {}", cap.name_fr);
        }
        self.selected = Some(id);
        self.status = format!("{} (capitale de {cname})", cap.name_fr);
    }
}

impl EcarteApp {
    /// Fenêtre de recherche et de placement de villes (outil V).
    fn city_window(&mut self, ctx: &egui::Context) {
        if !self.city_open {
            return;
        }
        let mut open = true;
        let mut place: Option<(String, f64, f64)> = None;
        egui::Window::new("Placer une ville")
            .open(&mut open)
            .resizable(true)
            .default_size(Vec2::new(430.0, 440.0))
            .show(ctx, |ui| {
                ui.label("Villes intégrées (nom, pays) — un clic place le point :");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.city_query).hint_text("Paris, Londres, France…"));
                    if ui.button("Effacer").clicked() {
                        self.city_query.clear();
                    }
                });
                let found = data::search_cities(&self.city_query, 60);
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    if found.is_empty() {
                        ui.label("Aucune ville trouvée.");
                    }
                    for c in &found {
                        let label = if c.name_fr == c.name {
                            format!("{} — {}", c.name, c.country)
                        } else {
                            format!("{} ({}) — {}", c.name_fr, c.name, c.country)
                        };
                        if ui.button(label).clicked() {
                            place = Some((c.name_fr.clone(), c.lon, c.lat));
                        }
                    }
                });
                ui.separator();
                ui.label("Autre ville : saisissez son nom et ses coordonnées.");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.city_manual_name).hint_text("Nom").desired_width(160.0));
                });
                ui.horizontal(|ui| {
                    ui.label("lon");
                    ui.add(egui::DragValue::new(&mut self.city_lon).speed(0.1).range(-180.0..=180.0));
                    ui.label("lat");
                    ui.add(egui::DragValue::new(&mut self.city_lat).speed(0.1).range(-90.0..=90.0));
                });
                ui.checkbox(&mut self.city_with_name, "Avec le nom");
                if ui.button("Placer ce point").clicked() {
                    let name = if self.city_manual_name.trim().is_empty() {
                        "Ville".to_string()
                    } else {
                        self.city_manual_name.trim().to_string()
                    };
                    place = Some((name, self.city_lon, self.city_lat));
                }
            });
        self.city_open = open;
        if let Some((name, lon, lat)) = place {
            self.place_city(&name, lon, lat);
        }
    }

    /// Ajoute un point de ville, modifiable ensuite comme n'importe quel élément.
    fn place_city(&mut self, name: &str, lon: f64, lat: f64) {
        let label = if self.city_with_name { name.to_string() } else { String::new() };
        let id = self.doc.add_item(
            "Ville",
            [255, 255, 255, 255],
            self.cur_stroke,
            1.5,
            Kind::Point {
                pos: Pos::Geo { lon, lat },
                radius: 6.0,
                shape: PointShape::Circle,
                label,
                label_size: 16.0,
            },
        );
        if let Some(it) = self.doc.item_mut(id) {
            it.name = format!("Ville : {name}");
        }
        self.selected = Some(id);
        self.tab = Tab::Items;
        self.status = format!("{name} placée ({lon:.3}° lon, {lat:.3}° lat)");
    }
}

fn handle_cursor(item: &Item, view: &View, kind: scene::HandleKind) -> egui::CursorIcon {
    use egui::CursorIcon::*;
    match kind {
        scene::HandleKind::Corner(c) => {
            if c % 2 == 0 { ResizeNwSe } else { ResizeNeSw }
        }
        scene::HandleKind::Radius => ResizeHorizontal,
        scene::HandleKind::TextSize => ResizeNwSe,
        scene::HandleKind::Vertex(i) => {
            let pts: Vec<P> = scene::positions(&item.kind).iter().filter_map(|p| view.pos_to_page(p)).collect();
            let n = pts.len();
            if n < 2 || i >= n {
                return Crosshair;
            }
            let j = if i + 1 < n { i + 1 } else { i - 1 };
            let (dx, dy) = (pts[i][0] - pts[j][0], pts[i][1] - pts[j][1]);
            let a = dy.atan2(dx).to_degrees().rem_euclid(180.0);
            if !(22.5..157.5).contains(&a) {
                ResizeHorizontal
            } else if a < 67.5 {
                ResizeNwSe
            } else if a < 112.5 {
                ResizeVertical
            } else {
                ResizeNeSw
            }
        }
    }
}

impl EcarteApp {
    /// Curseur selon l'interaction possible : poignée (redimensionnement), objet (déplacement), carte (saisie), outil de dessin.
    fn apply_cursor(&self, ctx: &egui::Context, view: &View, tool: Tool, hover: Option<P>, s: f32, hovered: bool) {
        use egui::CursorIcon as C;
        let selected = self.selected.and_then(|id| self.doc.items.iter().find(|i| i.id == id));
        let cursor = match &self.drag {
            Drag::Pan => Some(C::Grabbing),
            Drag::Move { .. } => Some(C::Move),
            Drag::Handle { orig, kind } => Some(handle_cursor(orig, view, *kind)),
            Drag::Create { .. } => Some(C::Crosshair),
            Drag::None if !hovered => None,
            Drag::None => match tool {
                Tool::Select => hover.and_then(|h| {
                    let on_handle = selected.and_then(|it| {
                        scene::handles(view, it)
                            .into_iter()
                            .find(|(p, _)| (p[0] - h[0]).hypot(p[1] - h[1]) <= 9.0 / s)
                            .map(|(_, k)| handle_cursor(it, view, k))
                    });
                    on_handle.or_else(|| {
                        let tol = 7.0 / s;
                        let over = self
                            .doc
                            .items
                            .iter()
                            .rev()
                            .filter(|i| i.visible)
                            .any(|it| scene::item_shape(view, it).is_some_and(|sh| scene::hit(&sh, h, tol + it.width / 2.0, it.fill[3] > 0)));
                        Some(if over { C::Move } else { C::Grab })
                    })
                }),
                Tool::Pan => Some(C::Grab),
                Tool::Text => Some(C::Text),
                _ => Some(C::Crosshair),
            },
        };
        if let Some(c) = cursor {
            ctx.set_cursor_icon(c);
        }
    }
}

// ------------------------------------------------------------ Mise à jour automatique

enum UpdMsg {
    Checked(Result<Option<update::Release>, String>, bool),
    Installed(Result<(), String>),
}

enum UpdState {
    Idle,
    Offered(update::Release),
    Downloading(update::Release),
    Ready(String),
    Failed(String),
}

enum UpdAction {
    Install,
    Later,
    Skip,
    Restart,
}

impl EcarteApp {
    fn check_updates(&mut self, manual: bool) {
        if self.upd_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.upd_rx = Some(rx);
        if manual {
            self.status = "Recherche de mises à jour…".into();
        }
        std::thread::spawn(move || {
            let _ = tx.send(UpdMsg::Checked(update::check(), manual));
        });
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.upd_rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        for m in msgs {
            match m {
                UpdMsg::Checked(res, manual) => {
                    self.upd_rx = None;
                    match res {
                        Ok(Some(rel)) => {
                            logs::info(&format!("mise à jour disponible : {} (actuel : {})", rel.tag, update::CURRENT));
                            if manual || self.settings.skipped_tag != rel.tag {
                                self.upd = UpdState::Offered(rel);
                            }
                        }
                        Ok(None) => {
                            logs::info("aucune mise à jour");
                            if manual {
                                self.status = if update::CURRENT == "dev" {
                                    "Build local : mises à jour automatiques désactivées".into()
                                } else {
                                    format!("Vous avez la dernière version ({})", update::CURRENT)
                                };
                            }
                        }
                        Err(e) => {
                            logs::error(&format!("recherche de mise à jour : {e}"));
                            if manual {
                                self.upd = UpdState::Failed(format!("Impossible de vérifier les mises à jour : {e}"));
                            }
                        }
                    }
                }
                UpdMsg::Installed(res) => {
                    self.upd_rx = None;
                    let tag = match &self.upd {
                        UpdState::Downloading(r) => r.tag.clone(),
                        _ => String::new(),
                    };
                    match res {
                        Ok(()) => {
                            logs::info(&format!("mise à jour installée : {tag}"));
                            self.upd = UpdState::Ready(tag);
                        }
                        Err(e) => {
                            logs::error(&format!("installation de la mise à jour : {e}"));
                            self.upd = UpdState::Failed(format!("La mise à jour a échoué : {e}"));
                        }
                    }
                }
            }
        }
    }

    fn update_popup(&mut self, ctx: &egui::Context) {
        if matches!(self.upd, UpdState::Idle) {
            return;
        }
        let mut action: Option<UpdAction> = None;
        let mut close = false;
        egui::Window::new("Mise à jour de E-cart-é")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                match &self.upd {
                    UpdState::Offered(r) => {
                        ui.label(format!("Une nouvelle version est disponible : {}", r.tag));
                        ui.label(format!("Version actuelle : {}", update::CURRENT));
                        if !r.notes.trim().is_empty() {
                            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                                ui.small(r.notes.trim());
                            });
                        }
                        ui.separator();
                        ui.label("Le logiciel sera téléchargé, remplacé, puis redémarrera. Pensez à enregistrer votre carte.");
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Mettre à jour maintenant").clicked() {
                                action = Some(UpdAction::Install);
                            }
                            if ui.button("Plus tard").clicked() {
                                action = Some(UpdAction::Later);
                            }
                            if ui.button("Ignorer cette version").clicked() {
                                action = Some(UpdAction::Skip);
                            }
                        });
                    }
                    UpdState::Downloading(r) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("Téléchargement de {}…", r.tag));
                        });
                    }
                    UpdState::Ready(tag) => {
                        ui.label(format!("Mise à jour {tag} installée."));
                        ui.label("Redémarrez pour l'utiliser (enregistrez d'abord votre carte).");
                        ui.horizontal(|ui| {
                            if ui.button("Redémarrer maintenant").clicked() {
                                action = Some(UpdAction::Restart);
                            }
                            if ui.button("Plus tard").clicked() {
                                action = Some(UpdAction::Later);
                            }
                        });
                    }
                    UpdState::Failed(e) => {
                        ui.colored_label(Color32::from_rgb(220, 90, 70), e);
                        ui.label("Vous pouvez aussi mettre à jour avec la commande ecarte-update (Linux) ou en téléchargeant la release.");
                        if ui.button("Fermer").clicked() {
                            close = true;
                        }
                    }
                    UpdState::Idle => {}
                }
            });
        if close {
            self.upd = UpdState::Idle;
        }
        match action {
            Some(UpdAction::Install) => {
                if let UpdState::Offered(rel) = std::mem::replace(&mut self.upd, UpdState::Idle) {
                    self.upd = UpdState::Downloading(rel.clone());
                    let (tx, rx) = mpsc::channel();
                    self.upd_rx = Some(rx);
                    std::thread::spawn(move || {
                        let _ = tx.send(UpdMsg::Installed(update::install(&rel)));
                    });
                }
            }
            Some(UpdAction::Later) => self.upd = UpdState::Idle,
            Some(UpdAction::Skip) => {
                if let UpdState::Offered(r) = &self.upd {
                    self.settings.skipped_tag = r.tag.clone();
                    self.settings.save();
                }
                self.upd = UpdState::Idle;
            }
            Some(UpdAction::Restart) => update::restart(),
            None => {}
        }
    }
}

#[cfg(test)]
mod spike_scan {
    use super::*;
    use std::collections::HashMap;

    /// Tessellate chaque contour comme à l'écran et détecte les « pointes » (sommets très loin du tracé).
    #[test]
    #[ignore]
    fn find_stroke_spikes() {
        let mut layers = HashMap::new();
        for id in ["lakes_110m", "rivers_110m"] {
            layers.insert(id.to_string(), Arc::new(crate::data::load(id).unwrap()));
        }
        let data = Data { base: Arc::new(crate::data::load("countries_110m").unwrap()), capitals: Arc::new(crate::data::capitals()), layers };
        let mut tess = epaint::Tessellator::new(1.0, epaint::TessellationOptions::default(), [1024, 1024], vec![]);
        let s = 0.7f32;
        let mut found = 0;
        let mut lon = 0.0;
        while lon <= 60.0 {
            let mut lat = -50.0;
            while lat <= 10.0 {
                for zoom in [2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 12.0] {
                    let mut d = Document::default();
                    d.map.center_lon = lon;
                    d.map.center_lat = lat;
                    d.map.zoom = zoom;
                    for u in convert(&scene::build(&d, &data)) {
                        if let U::Stroke { pts, closed, color, width, .. } = u {
                            let v: Vec<Pos2> = pts.iter().map(|p| Pos2::new(p[0] * s, p[1] * s)).collect();
                            if v.len() < 2 {
                                continue;
                            }
                            let st = epaint::Stroke::new((width * s).max(0.4), color);
                            let shape = if closed { epaint::Shape::closed_line(v.clone(), st) } else { epaint::Shape::line(v.clone(), st) };
                            let mut mesh = epaint::Mesh::default();
                            tess.tessellate_shape(shape, &mut mesh);
                            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                            for p in &v {
                                x0 = x0.min(p.x);
                                y0 = y0.min(p.y);
                                x1 = x1.max(p.x);
                                y1 = y1.max(p.y);
                            }
                            let pad = 50.0;
                            for vert in &mesh.vertices {
                                let p = vert.pos;
                                if !(p.x.is_finite() && p.y.is_finite()) || p.x < x0 - pad || p.x > x1 + pad || p.y < y0 - pad || p.y > y1 + pad {
                                    if found < 8 {
                                        found += 1;
                                        println!("SPIKE lon={lon} lat={lat} z={zoom} closed={closed} n={} vert={:?} bbox=({x0},{y0},{x1},{y1})", v.len(), p);
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
                lat += 2.5;
            }
            lon += 2.5;
        }
        println!("scan done, spikes={found}");
    }
}

/// Nettoie un contour avant tessellation par egui : points doublés, point final = premier,
/// et « pointes » (retours à 180°) qui font générer à egui des sommets énormes ou NaN.
fn clean_path(pts: &[P], closed: bool) -> Vec<P> {
    let mut v: Vec<P> = Vec::with_capacity(pts.len());
    for p in pts {
        if !(p[0].is_finite() && p[1].is_finite()) {
            continue;
        }
        if v.last().is_none_or(|l| (l[0] - p[0]).abs() > 1e-3 || (l[1] - p[1]).abs() > 1e-3) {
            v.push(*p);
        }
    }
    for _ in 0..8 {
        if closed && v.len() > 1 {
            let (f, l) = (v[0], v[v.len() - 1]);
            if (f[0] - l[0]).abs() <= 1e-3 && (f[1] - l[1]).abs() <= 1e-3 {
                v.pop();
            }
        }
        let n = v.len();
        if n < 3 {
            break;
        }
        let mut keep = vec![true; n];
        let mut changed = false;
        let range = if closed { 0..n } else { 1..n - 1 };
        for i in range {
            let (a, b, c) = (v[(i + n - 1) % n], v[i], v[(i + 1) % n]);
            let (u, w) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
            let cross = u[0] * w[1] - u[1] * w[0];
            let dot = u[0] * w[0] + u[1] * w[1];
            let (lu, lw) = (u[0].hypot(u[1]), w[0].hypot(w[1]));
            // demi-tour quasi parfait : le sommet est une pointe
            if dot < 0.0 && cross.abs() <= 1e-3 * lu * lw {
                keep[i] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
        v = v.into_iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| p).collect();
    }
    v
}

// ------------------------------------------------------------ Fond de carte importé

impl EcarteApp {
    /// Outil « Calage » : le clic donne le pixel de l'image où se trouve le lieu attendu.
    fn place_calib_point(&mut self, view: &View, p: P) {
        let Some(target) = self.calib_target.clone() else {
            self.status = "Choisissez d'abord une ville dans l'onglet Fond.".into();
            self.tool = Tool::Select;
            return;
        };
        let Some(img) = self.doc.map.image.as_mut() else { return };
        let Some((u, v)) = img.page_to_px(view, p) else {
            self.status = "Cliquez sur l'image du fond.".into();
            return;
        };
        img.points.push(crate::basemap::CtrlPoint { u, v, ..target });
        let n = img.points.len();
        self.calib_target = None;
        self.tool = Tool::Select;
        if n >= 2 {
            match img.calibrate(view) {
                Some(_) => {
                    let err = img.residual_km().map(|e| format!(" — écart moyen ≈ {e:.0} km")).unwrap_or_default();
                    self.status = format!("Fond calé sur {n} points{err}.");
                    // Une fois calé, le fond généré peut servir de contrôle.
                    self.doc.map.graticule.labels = true;
                }
                None => self.status = "Calage impossible : points confondus ?".into(),
            }
        } else {
            self.status = "Point enregistré. Ajoutez au moins un second point éloigné du premier.".into();
        }
    }

    fn panel_fond(&mut self, ui: &mut egui::Ui) {
        ui.heading("Fond de carte importé");
        ui.label("Image (PNG, JPG), SVG ou PDF : un fond fourni par le professeur, d-maps, etc. Vous pouvez aussi glisser le fichier sur la fenêtre.");
        ui.horizontal(|ui| {
            if ui.button("Importer un fond…  Ctrl+I").clicked() {
                self.pick_base();
            }
            if self.doc.map.image.is_some() && ui.button("Retirer").clicked() {
                self.doc.map.image = None;
                self.doc.map.show_base = true;
                self.calib_target = None;
            }
        });
        let view = View::new(&self.doc);
        let Some(img) = self.doc.map.image.as_mut() else {
            ui.separator();
            ui.label("Conseil : choisissez d'abord la projection du fond (onglet Carte, par ex. « Bertin 1953 » pour les fonds d-maps du monde), puis calez-le sur 2 à 4 villes : les pays coloriés, villes et capitales se placeront alors au bon endroit.");
            return;
        };
        ui.label(format!("{} — {} × {} px", img.name, img.w, img.h));
        let mut reimport: Option<usize> = None;
        if self.pdf_pages > 1 && img.source.to_ascii_lowercase().ends_with(".pdf") {
            ui.horizontal(|ui| {
                ui.label("Page du PDF");
                let mut pg = img.page + 1;
                if ui.add(egui::DragValue::new(&mut pg).range(1..=self.pdf_pages)).changed() {
                    reimport = Some(pg - 1);
                }
                ui.label(format!("/ {}", self.pdf_pages));
            });
        }
        ui.separator();
        ui.heading("Affichage");
        ui.checkbox(&mut img.visible, "Afficher le fond importé");
        ui.add(egui::Slider::new(&mut img.opacity, 0.05..=1.0).text("opacité"));
        ui.checkbox(&mut img.white_transparent, "Blanc transparent (les couleurs passent dessous)");
        ui.checkbox(&mut img.above, "Au-dessus du fond généré");
        ui.checkbox(&mut self.doc.map.show_base, "Afficher le fond généré (océans, terres, frontières)");
        ui.small("Les pays coloriés (outil pinceau) restent visibles même si le fond généré est masqué.");
        if ui.button("Colorier des zones (outil Aplat, B)").on_hover_text("Clic dans une zone fermée de l'image : pays, région, océan… avec couleur et motif (hachures, points…).").clicked() {
            self.tool = Tool::Bucket;
        }

        ui.separator();
        ui.heading("Recadrage");
        ui.horizontal(|ui| {
            let labels = ["G", "H", "D", "B"];
            for (k, l) in labels.iter().enumerate() {
                let mut pc = img.crop[k] * 100.0;
                if ui.add(egui::DragValue::new(&mut pc).range(0.0..=100.0).speed(0.2).max_decimals(1).prefix(format!("{l} ")).suffix(" %")).changed() {
                    img.crop[k] = pc / 100.0;
                }
            }
        });
        let mut crop_tool = false;
        let mut fit = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Tracer à la souris").on_hover_text("Glissez sur la carte pour délimiter la partie à garder").clicked() {
                crop_tool = true;
            }
            if ui.button("Détecter le cadre").clicked() {
                if let Some(d) = crate::basemap::decoded(&img.data, false) {
                    match crate::basemap::detect_frame(&d) {
                        Some(c) => img.crop = c,
                        None => self.status = "Aucun cadre détecté.".into(),
                    }
                }
            }
            if ui.button("Image entière").clicked() {
                img.crop = [0.0, 0.0, 1.0, 1.0];
            }
        });

        ui.separator();
        ui.heading("Position");
        let mut fit_page = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Ajuster au cadre").on_hover_text("Pose le fond dans le cadre de la carte, sans calage").clicked() {
                fit = true;
            }
            if ui.button("Adapter la page au fond").on_hover_text("Donne au cadre les proportions du fond").clicked() {
                fit_page = true;
            }
        });

        ui.separator();
        ui.heading("Calage géographique");
        ui.label(format!("Projection du calage : {}", img.calib.proj.label()));
        ui.small("1. Choisissez dans l'onglet Carte la projection du fond.  2. Pour chaque point : choisissez une ville, puis cliquez sur sa position dans l'image. 2 points suffisent ; 3 ou plus corrigent les déformations.");
        let mut del: Option<usize> = None;
        for (i, cp) in img.points.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("{}. {} ({:.2}°, {:.2}°)", i + 1, cp.name, cp.lon, cp.lat));
                if ui.small_button("x").clicked() {
                    del = Some(i);
                }
            });
        }
        let mut recal = false;
        if let Some(i) = del {
            img.points.remove(i);
            recal = img.points.len() >= 2;
        }
        if let Some(e) = img.residual_km() {
            ui.label(format!("Écart moyen des points : ≈ {e:.0} km"));
        }
        let mut start: Option<crate::basemap::CtrlPoint> = None;
        match &self.calib_target {
            Some(t) => {
                ui.colored_label(Color32::from_rgb(220, 120, 20), format!("Cliquez sur « {} » dans l'image… (Échap pour annuler)", t.name));
            }
            None => {
                ui.horizontal(|ui| {
                    ui.label("Ville");
                    let r = ui.add(egui::TextEdit::singleline(&mut self.calib_query).hint_text("Paris, Tokyo…").desired_width(150.0));
                    // Entrée : prend la première ville proposée.
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        if let Some(c) = data::find_cities(&self.calib_query, 1).into_iter().next() {
                            start = Some(crate::basemap::CtrlPoint { name: c.name_fr.clone(), lon: c.lon, lat: c.lat, u: 0.0, v: 0.0 });
                        }
                    }
                });
                if !self.calib_query.trim().is_empty() {
                    for c in data::find_cities(&self.calib_query, 6) {
                        if ui.button(format!("{} — {}", c.name_fr, c.country)).clicked() {
                            start = Some(crate::basemap::CtrlPoint { name: c.name_fr.clone(), lon: c.lon, lat: c.lat, u: 0.0, v: 0.0 });
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.label("ou lon");
                    ui.add(egui::DragValue::new(&mut self.calib_lon).speed(0.1).range(-180.0..=180.0));
                    ui.label("lat");
                    ui.add(egui::DragValue::new(&mut self.calib_lat).speed(0.1).range(-90.0..=90.0));
                    if ui.button("Placer").clicked() {
                        start = Some(crate::basemap::CtrlPoint { name: format!("{:.1}°, {:.1}°", self.calib_lon, self.calib_lat), lon: self.calib_lon, lat: self.calib_lat, u: 0.0, v: 0.0 });
                    }
                });
            }
        }
        if !img.points.is_empty() && ui.button("Effacer les points de calage").clicked() {
            img.points.clear();
        }
        if recal {
            img.calibrate(&view);
        }
        if crop_tool {
            self.tool = Tool::Crop;
            self.status = "Glissez sur la carte pour délimiter la partie du fond à garder.".into();
        }
        if let Some(t) = start {
            self.status = format!("Cliquez sur « {} » dans l'image du fond.", t.name);
            self.calib_target = Some(t);
            self.calib_query.clear();
            self.tool = Tool::Calib;
        }
        if fit_page {
            let [u0, v0, u1, v1] = img.crop_px();
            let ratio = ((u1 - u0) / (v1 - v0)) as f32;
            let m = self.doc.page.margins;
            let fw = self.doc.page.w - m[0] - m[2];
            self.doc.page.h = (fw / ratio + m[1] + m[3]).clamp(200.0, 8000.0);
            fit = true;
        }
        if fit {
            self.doc.map.zoom = 1.0;
            self.doc.map.pan = [0.0, 0.0];
            let view = View::new(&self.doc);
            if let Some(img) = self.doc.map.image.as_mut() {
                img.fit_to_frame(&view);
                img.points.clear();
            }
        }
        if let Some(pg) = reimport {
            if let Some(src) = self.doc.map.image.as_ref().map(|i| PathBuf::from(&i.source)) {
                self.import_base(src, pg);
            }
        }
    }
}
