# E-cart-é

Outil de cartographie léger (Rust), pensé pour les petites machines : fonds de carte avec
cadrage, graticule et libellés intégrés, annotations (titres, flèches, points, cercles,
rectangles, polygones, textes), coloriage de pays, **aplats et hachures**, légende, échelle,
flèche du nord, **import de fonds de carte** (image, SVG, PDF), export **SVG / PNG / JPG**.
Linux et Windows natifs.

## Hors ligne d'abord

- Fonctionne **sans connexion** : pays 1:110m, lacs et fleuves 1:110m sont intégrés à l'exécutable.
- Onglet **Données** : télécharge (si besoin) des jeux plus détaillés (pays 1:50m, lacs/fleuves 1:50m,
  régions/États) puis les met en cache ; ils restent utilisables hors ligne.
- Synchronisation optionnelle (au démarrage si en ligne, ou à la demande) : mise à jour via ETag,
  jamais bloquante ; un échec réseau conserve le cache.
- Cache : `%APPDATA%\ecarte` (Windows) ou `~/.local/share/ecarte` (Linux) ; `ECARTE_DATA` pour le changer.

## Fonctions

- Projections : Mercator, équirectangulaire, sinusoïdale, Mollweide, orthographique, azimutale
  équivalente, stéréographique, conique conforme de Lambert, polaire (azimutale équidistante,
  pôle Nord ou Sud) et **Bertin 1953** (celle de nombreux fonds scolaires, d-maps…).
- Navigation : zoom à la molette ou au pavé tactile **vers le curseur**, déplacement à la souris
  ou aux flèches, `+`/`-`, `Origine`/`0` = monde entier.
- Motifs de remplissage : plein, hachures ╱ ╲, hachures croisées, lignes horizontales ou
  verticales, quadrillage, pointillés, gros points. Pour les pays coloriés (outil pinceau), les
  cercles, rectangles, polygones, les aplats et les entrées de légende (exportés en SVG/PNG/JPG).
- Graticule : pas, couleur, pointillés, étiquettes sur les côtés choisis. Cadre simple / double / bandes alternées.
- Éléments : texte (rotation, halo), points (6 formes), cercles en km ou px, lignes et flèches
  (grand cercle optionnel ; coupure correcte à l'antiméridien et aux zones masquées), rectangles,
  polygones, polylignes ; ordre, visibilité, duplication, annuler/rétablir.
- Tracés fléchés : outil **Flèche** (A, glisser) et **Flèche courbe** (F, clics puis double-clic :
  courbe lissée passant par les points). Pointe pleine, ouverte ou **flèche de flux** épaisse
  (corps rempli, largeur = 2,5 × l'épaisseur), au début et/ou à la fin. Style de trait : plein,
  tirets, points, tiret-point (aussi pour cercles, rectangles et polygones). « Courbe lissée »
  s'active aussi sur une polyligne existante.
- Légende : chaque entrée est une surface (avec motif), un trait, une flèche, un flux ou un point ;
  **Depuis la carte** ajoute pays coloriés, aplats, traits et flèches.
- Villes : outil **Ville** (touche V) : recherche parmi 243 villes intégrées ou saisie libre de
  coordonnées, puis point nommé placé sur la carte.
- Fichiers `.ecarte` (JSON, le fond importé y est inclus). Export PNG/JPG jusqu'à 600 dpi, SVG vectoriel.
- Confirmation avant de quitter / ouvrir / créer si le document a des modifications non
  enregistrées (« • » dans le titre de la fenêtre).

Raccourcis : molette = zoom vers le curseur ; ✋/clic milieu = déplacer ; flèches = déplacer la
carte (ou l'élément sélectionné, Maj = ×10) ; S H T P C L A F R G M V K B = outils ;
Ctrl+N, Ctrl+O, Ctrl+S, Ctrl+Maj+S, Ctrl+E (exporter), Ctrl+I (importer un fond), Ctrl+D
(dupliquer), Ctrl+Z/Y, Suppr, Échap.

## Fonds de carte importés

Pour travailler sur le fond fourni par le professeur (d-maps, fiche d'évaluation…) :

1. **Fichier > Importer un fond de carte** (Ctrl+I) ou glisser le fichier sur la fenêtre :
   PNG, JPG, SVG ou PDF (une page au choix). Le cadre de la carte est détecté automatiquement
   (en-tête, tableau de notation… sont retirés) ; recadrage modifiable dans l'onglet **Fond importé**.
2. Choisir dans **Carte** la projection du fond (souvent *Bertin 1953* pour d-maps).
3. **Calage** (onglet Fond importé) : taper une ville (Entrée), puis cliquer sur sa position
   dans l'image ; 2 villes suffisent, 3 ou plus corrigent les déformations. L'écart moyen est affiché.
   Une fois calé, le fond suit le zoom, le déplacement et même un changement de projection (reprojection).
4. Annoter : villes, flèches, pays coloriés (le fond généré peut rester masqué) et **aplats**.

### Aplats (outil pot de peinture, touche B)

Un fond importé n'a pas de pays « connus » de l'application : l'outil **Aplat** remplit la zone
fermée cliquée de l'image (pays, région, océan…), comme un pot de peinture, avec la couleur et le
motif choisis. L'aplat est posé **sous** le fond : ses traits et ses noms restent visibles.

- Clic sur un aplat existant : nouvelle couleur / nouveau motif ; clic droit : effacer.
- **Refermer** (px) : referme les petites coupures des traits si l'aplat « fuit » (frontières en
  pointillés…) ; Ctrl+Z annule.
- Les aplats sont géographiques (ils suivent la carte) : calez le fond avant de les poser.
- **Légende > Depuis la carte** crée les entrées avec leurs motifs.

## Compiler

```sh
# Debian / antiX
sudo apt install build-essential pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev
cargo build --release
```

Données : [Natural Earth](https://www.naturalearthdata.com/) (domaine public).

## Installation sur antiX / Debian (IceWM)

Le dépôt est privé : le script utilise `gh` (connecté) ou un jeton.

```sh
gh auth login                       # une seule fois (ou: export GITHUB_TOKEN=...)
gh api repos/Paulem79/ecarte/contents/install.sh -H "Accept: application/vnd.github.raw" > install.sh
sh install.sh                       # installe, ou met à jour si déjà installé
```

- Installe dans `~/.local/bin/ecarte`, ajoute le lanceur au menu IceWM (Applications) et l'icône.
- Mise à jour ensuite : commande `ecarte-update` (ou `sh install.sh`). `--force` réinstalle, `--uninstall` supprime.
- Chaque commit sur `main` publie une release (Linux + Windows) via GitHub Actions.

## Dépannage

- **Aide > Ouvrir les logs** : journal dans `~/.local/share/ecarte/ecarte.log` (démarrage, enregistrements, exports, synchronisations, plantages).
- Les boîtes de dialogue de fichiers utilisent GTK3 sous Linux (pas de portail XDG requis).
- Depuis un clone du dépôt : `git pull && ./install.sh` installe les dépendances manquantes (apt) puis la dernière release.

## Capitales

- Onglet **Carte > Capitales** : *Aucune*, *Points* ou *Points + noms* (forme, taille, couleurs, seulement les pays coloriés). Les noms qui se chevauchent sont masqués (les plus peuplées d'abord).
- Outil **Capitale** (touche M) : clic sur un pays -> point à sa capitale, avec ou sans nom, modifiable ensuite comme n'importe quel élément.
- 215 capitales intégrées (Natural Earth), donc disponibles hors ligne.

## Mise à jour automatique

Au démarrage (désactivable dans **Aide**), l'application cherche une release plus récente et propose, dans une fenêtre, de
**mettre à jour maintenant**, **plus tard** ou **ignorer cette version**. Elle télécharge le binaire Linux ou Windows, remplace
l'exécutable, puis redémarre à la demande. **Aide > Rechercher des mises à jour** force la vérification.

Dépôt privé : l'application utilise `GITHUB_TOKEN`/`GH_TOKEN`, un fichier `token` dans le dossier de données
(`~/.local/share/ecarte/token` ou `%APPDATA%\ecarte\token`), ou `gh auth token`. Sans accès, la vérification est
simplement ignorée (voir les logs). Les compilations locales (`cargo build`) ne se mettent pas à jour seules.
