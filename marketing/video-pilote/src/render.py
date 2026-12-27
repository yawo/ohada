#!/usr/bin/env python3
"""Rendu local de la vidéo pilote Ohada (issue #183).

Outil : Python + Pillow + ffmpeg. Aucun appel externe au rendu :
les captures et la voix off de synthèse sont versionnées dans le projet.
Le même montage produit le 9:16 (1080x1920) et le 16:9 (1920x1080).
Textes à l'écran : ceux du storyboard v1, au mot près.
"""
from __future__ import annotations

import argparse
import math
import subprocess
import sys
import wave
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
CAPTURES = ROOT / "captures"
AUDIO = ROOT / "audio"
RENDU = ROOT / "rendu"
FPS = 30

VERT = (18, 58, 51)       # #123A33
CREME = (244, 239, 236)   # #F4EFEC
OR = (224, 189, 117)      # #E0BD75
BLANC = (255, 255, 255)
ENCRE = (32, 42, 39)
GRIS = (105, 112, 108)

# Durées du storyboard (total 80 s).
SCENES = [
    {"duree": 6, "textes": ["Chaque fin de mois, la même pile.", "Factures. Reçus. Relevés."]},
    {"duree": 6, "textes": ["La pièce arrive.", "L'IA prépare l'écriture.", "Vous décidez."]},
    {"duree": 10, "textes": ["PDF, photo, scan. 20 Mo.",
                             "Le même fichier envoyé deux fois ? Il est reconnu et écarté."]},
    {"duree": 11, "textes": ["Montant HT. TVA 18 %. TTC.",
                             "Chaque valeur reste rattachée à sa ligne du document."]},
    {"duree": 11, "textes": ["Débit 334. TVA 4452. Fournisseur 401.",
                             "Équilibrée. Toujours.",
                             "Rien n'est comptabilisé sans votre validation."]},
    {"duree": 10, "textes": ["Un humain dans la boucle. Toujours.",
                             "Le compte proposé ne vous va pas ? Vous le corrigez."]},
    {"duree": 8, "textes": ["Journal des achats. 88 500 XOF.",
                             "Relevés bancaires rapprochés."]},
    {"duree": 10, "textes": ["SYSCOHADA révisé · XOF",
                            "Pack Togo 2026 : règles clés confirmées par un expert",
                            "Chaque dossier est isolé. Chaque décision est tracée."]},
    {"duree": 8, "textes": ["Un dossier fictif. Quinze minutes.",
                            "On vous montre. Vous décidez."]},
]
DUREE_TOTALE = sum(s["duree"] for s in SCENES)
DEBUTS = []
_acc = 0
for _s in SCENES:
    DEBUTS.append(_acc)
    _acc += _s["duree"]

CAP = {
    "revue": "cloud-browser-20261227-201141.png",
    "correction": "cloud-browser-20261227-201156.png",
    "rappro_suggestion": "cloud-browser-20261227-202046.png",
    "rappro_fait": "cloud-browser-20261227-202052.png",
    "grand_livre": "cloud-browser-20261227-202103.png",
    "importer": "cloud-browser-20261227-202110.png",
    "accueil": "cloud-browser-20261227-202117.png",
}

_font_cache: dict = {}
_cap_cache: dict = {}
_crop_cache: dict = {}
_card_cache: dict = {}
_fond_cache: dict = {}


def font(size: int, serif: bool = False, bold: bool = False) -> ImageFont.FreeTypeFont:
    key = (size, serif, bold)
    if key not in _font_cache:
        candidates = (
            ["/usr/share/fonts/truetype/noto/NotoSerif-Bold.ttf",
             "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf"]
            if serif and bold else
            ["/usr/share/fonts/truetype/noto/NotoSerif-Regular.ttf",
             "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf"]
            if serif else
            ["/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
             "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"]
            if bold else
            ["/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
             "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]
        )
        for path in candidates:
            if Path(path).exists():
                _font_cache[key] = ImageFont.truetype(path, size)
                break
        else:
            _font_cache[key] = ImageFont.load_default(size=size)
    return _font_cache[key]


def capture(name: str) -> Image.Image:
    if name not in _cap_cache:
        _cap_cache[name] = Image.open(CAPTURES / CAP[name]).convert("RGB")
    return _cap_cache[name]


def crop(name: str, box: tuple) -> Image.Image:
    # Cache stable : carte_capture clé sur id(), un crop éphémère réutiliserait
    # l'id d'un crop libéré et servirait une ancienne capture (scène 7).
    if (name, box) not in _crop_cache:
        _crop_cache[(name, box)] = capture(name).crop(box)
    return _crop_cache[(name, box)]


def ease(x: float) -> float:
    x = max(0.0, min(1.0, x))
    return 1 - (1 - x) ** 3


def clamp01(x: float) -> float:
    return max(0.0, min(1.0, x))


def wrap(draw: ImageDraw.ImageDraw, text: str, fnt, max_w: int) -> list[str]:
    lines, cur = [], ""
    for word in text.split():
        trial = f"{cur} {word}".strip()
        if draw.textlength(trial, font=fnt) <= max_w or not cur:
            cur = trial
        else:
            lines.append(cur)
            cur = word
    if cur:
        lines.append(cur)
    return lines


def texte_centre(img, text, cx, y, size, color=ENCRE, serif=True, bold=False,
                 max_w=None, alpha=255, line_gap=1.18):
    """Dessine un texte centré, retourne la hauteur occupée."""
    draw = ImageDraw.Draw(img, "RGBA")
    fnt = font(size, serif=serif, bold=bold)
    lines = wrap(draw, text, fnt, max_w or img.width - 120)
    h = int(size * line_gap)
    for i, line in enumerate(lines):
        w = draw.textlength(line, font=fnt)
        draw.text((cx - w / 2, y + i * h), line, font=fnt,
                  fill=color + (alpha,))
    return h * len(lines)


def carte_capture(img, cap_img, box, radius=26, zoom=1.0):
    """Pose une capture dans une carte arrondie avec ombre, sans troncature."""
    x, y, w, h = box
    key = (id(cap_img), cap_img.size, box, radius)
    if key not in _card_cache:
        scale = min(w / cap_img.width, h / cap_img.height)
        nw, nh = int(cap_img.width * scale), int(cap_img.height * scale)
        resized = cap_img.resize((nw, nh), Image.LANCZOS)
        fond = Image.new("RGB", (w, h), BLANC)
        fond.paste(resized, ((w - nw) // 2, (h - nh) // 2))
        layer = Image.new("RGBA", (w + 40, h + 48), (0, 0, 0, 0))
        shadow = Image.new("RGBA", layer.size, (0, 0, 0, 0))
        ImageDraw.Draw(shadow).rounded_rectangle(
            [26, 32, w + 26, h + 32], radius=radius, fill=(18, 58, 51, 70))
        layer = Image.alpha_composite(
            layer, shadow.filter(ImageFilter.GaussianBlur(14)))
        mask = Image.new("L", (w, h), 0)
        ImageDraw.Draw(mask).rounded_rectangle([0, 0, w, h], radius=radius, fill=255)
        layer.paste(fond, (20, 16), mask)
        ImageDraw.Draw(layer).rounded_rectangle(
            [20, 16, 20 + w, 16 + h], radius=radius,
            outline=(210, 202, 192, 255), width=2)
        _card_cache[key] = (layer, (x + (w - nw) // 2, y + (h - nh) // 2, nw, nh))
    layer, reel = _card_cache[key]
    base = img.convert("RGBA")
    base.alpha_composite(layer, (x - 20, y - 16))
    img.paste(base.convert("RGB"), (0, 0))
    return reel


def surligner(img, box, alpha=255, width=6):
    d = ImageDraw.Draw(img, "RGBA")
    x, y, w, h = box
    d.rounded_rectangle([x, y, x + w, y + h], radius=14,
                        outline=OR + (alpha,), width=width)


# Poids des phrases calés sur la voix off (pas des parts égales).
POIDS_PHRASES = [
    [0.40, 0.60], [0.34, 0.33, 0.33], [0.25, 0.75], [0.30, 0.70],
    [0.38, 0.20, 0.42], [0.30, 0.70], [0.32, 0.68],
    [0.25, 0.33, 0.42], [0.50, 0.50],
]


# Débuts de phrases relevés sur la voix régénérée le 27/12 depuis
# audio/voix-off.txt (silencedetect + transcription horodatée) : le
# sous-titre et le visuel suivent la parole, scène par scène. Temps
# locaux de scène = 0,7 s de pose + début dans le paragraphe, divisé
# par le tempo quand le paragraphe dépasse la scène (sc. 5 : 1,023,
# sc. 8 : 1,007). Aucune phrase retirée dans la piste : « Sous le
# seuil… » n'y figure plus, vérifié par transcription de la piste.
PHRASE_DEBUTS = {
    0: [0.7, 2.84],
    1: [0.7, 1.86, 3.70],
    2: [0.7, 4.03],
    3: [0.7, 4.71],
    4: [0.7, 6.76, 8.27],
    5: [0.7, 2.82],
    6: [0.7, 4.21],
    7: [0.7, 2.94, 6.75],
    8: [0.7, 2.87],
}


def phrase_courante(scene_idx: int, t: float) -> tuple[str, float]:
    textes = SCENES[scene_idx]["textes"]
    if scene_idx in PHRASE_DEBUTS:
        bornes = PHRASE_DEBUTS[scene_idx]
        i = max([j for j in range(len(textes)) if t >= bornes[j]] or [0])
        return textes[i], clamp01((t - bornes[i]) / 0.45)
    duree = SCENES[scene_idx]["duree"]
    bornes = [0.0]
    for poids in POIDS_PHRASES[scene_idx]:
        bornes.append(bornes[-1] + poids * duree)
    i = max(j for j in range(len(textes)) if t >= bornes[j])
    return textes[i], clamp01((t - bornes[i]) / 0.45)


def bandeau_sous_titre(img, scene_idx: int, t: float, portrait: bool):
    phrase, apparition = phrase_courante(scene_idx, t)
    W, H = img.size
    if portrait:
        y0, y1 = H - 330, H - 90
        size = 54
    else:
        y0, y1 = H - 185, H - 35
        size = 46
    d = ImageDraw.Draw(img, "RGBA")
    d.rounded_rectangle([48, y0, W - 48, y1], radius=28, fill=VERT + (242,))
    d.rectangle([48, y0, 58, y1], fill=OR + (255,))
    # Taille réduite si la phrase est longue, jamais tronquée.
    while size > 30:
        fnt = font(size, serif=False, bold=True)
        if len(wrap(d, phrase, fnt, W - 220)) <= 2:
            break
        size -= 4
    fnt = font(size, serif=False, bold=True)
    lines = wrap(d, phrase, fnt, W - 220)
    total_h = len(lines) * int(size * 1.22)
    y = y0 + ((y1 - y0) - total_h) // 2 + int((1 - ease(apparition)) * 18)
    for i, line in enumerate(lines):
        w = d.textlength(line, font=fnt)
        d.text(((W - w) / 2, y + i * int(size * 1.22)), line, font=fnt,
               fill=BLANC + (int(255 * ease(apparition)),))


def entete(img, portrait: bool, sombre: bool = False):
    d = ImageDraw.Draw(img, "RGBA")
    color = BLANC if sombre else VERT
    d.text((56, 44), "Ohada", font=font(46, serif=True, bold=True), fill=color + (255,))
    d.rectangle([56, 108, 150, 114], fill=OR + (255,))


def zone_capture(portrait: bool):
    if portrait:
        return (50, 420, 980, 760)
    return (150, 150, 1620, 700)


# ---------------------------------------------------------------- scènes

def scene_1(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), CREME)
    entete(img, portrait)
    facture = crop("revue", (255, 300, 690, 590))
    accueil = crop("accueil", (0, 55, 1600, 813))
    cx, cy = W // 2, (760 if portrait else 470)
    # Pile de pièces qui s'empilent puis se tassent (prépare Pile → feuille).
    for i in range(5):
        p = ease(clamp01((t - i * 0.45) / 0.7))
        if p <= 0:
            continue
        angle = (-7 + i * 3.5) * (1 - clamp01((t - 4.6) / 1.2))
        w = int((780 if portrait else 620) * (0.92 + 0.02 * i))
        h = int(w * facture.height / facture.width)
        card = facture.resize((w, h), Image.LANCZOS).rotate(
            angle, expand=True, fillcolor=BLANC)
        x = cx - card.width // 2 + int((i - 2) * 26 * (1 - clamp01((t - 4.6) / 1.2)))
        y = cy - card.height // 2 - int((1 - p) * 260) + (i - 2) * 14
        img.paste(card, (x, y))
    # Téléphone à droite avec l'accueil.
    if t > 1.6:
        p = ease(clamp01((t - 1.6) / 0.8))
        pw = 300 if portrait else 270
        ph = int(pw * 1.9)
        px = W - pw - (70 if portrait else 150)
        py = (940 if portrait else 300) + int((1 - p) * 160)
        d = ImageDraw.Draw(img)
        d.rounded_rectangle([px, py, px + pw, py + ph], radius=42, fill=VERT)
        inner = accueil.resize((pw - 24, ph - 24), Image.LANCZOS)
        mask = Image.new("L", inner.size, 0)
        ImageDraw.Draw(mask).rounded_rectangle(
            [0, 0, inner.width, inner.height], radius=32, fill=255)
        img.paste(inner, (px + 12, py + 12), mask)
    bandeau_sous_titre(img, 0, t, portrait)
    return img


def scene_2(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), VERT)
    entete(img, portrait, sombre=True)
    lignes = SCENES[1]["textes"]
    size = 92 if portrait else 96
    y = (620 if portrait else 300)
    curseur = y
    for i, ligne in enumerate(lignes):
        # Empiler les blocs mesurés après retour à la ligne, pas les lignes.
        fnt = font(size, serif=True, bold=(i == 2))
        nb = len(wrap(ImageDraw.Draw(img), ligne, fnt, W - 140))
        hauteur = nb * int(size * 1.18)
        p = ease(clamp01((t - PHRASE_DEBUTS[1][i]) / 0.7))
        if p > 0:
            zoom = 1.0
            if i == 2 and t > 4.9:  # prépare Iris sur le mot
                zoom = 1 + ease(clamp01((t - 4.9) / 1.0)) * 0.55
            texte_centre(img, ligne, W // 2, curseur,
                         int(size * zoom), color=BLANC, serif=True,
                         bold=(i == 2), max_w=W - 140,
                         alpha=int(255 * p))
            d = ImageDraw.Draw(img, "RGBA")
            ly = curseur + hauteur + int(size * 0.12)
            d.rectangle([W // 2 - 320, ly, W // 2 - 320 + int(640 * p), ly + 5],
                        fill=OR + (255,))
        curseur += hauteur + int(size * 0.45)
    bandeau_sous_titre(img, 1, t, portrait)
    return img


def scene_3(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), CREME)
    entete(img, portrait)
    # Cadré sous la barre de navigation anglaise, badge Copilot hors champ.
    if portrait:
        haut = crop("importer", (210, 70, 960, 430))
        bas = crop("importer", (210, 430, 960, 700))
        carte_capture(img, haut, (50, 210, 980, 560))
        box = carte_capture(img, bas, (50, 820, 980, 560))
    else:
        cap = crop("importer", (210, 70, 960, 700))
        box = carte_capture(img, cap, zone_capture(portrait))
    x, y, w, h = box
    d = ImageDraw.Draw(img, "RGBA")
    # PDF qui se dépose dans la zone d'envoi.
    if t < 4.2:
        p = ease(clamp01(t / 2.6))
        chip_w, chip_h = 300, 92
        cx = x + w // 2 - chip_w // 2
        cy = y - 40 + int(p * (h * 0.30))
        d.rounded_rectangle([cx, cy, cx + chip_w, cy + chip_h], radius=18,
                            fill=VERT + (245,))
        texte_centre(img, "FACT-DEMO-TG-261227-06", cx + chip_w // 2, cy + 28,
                     30, color=BLANC, serif=False, bold=True)
    # Barre de progression.
    if 2.4 < t < 5.6:
        p = clamp01((t - 2.4) / 3.2)
        bx, by, bw = x + 90, (700 if portrait else y + h - 120), w - 180
        d.rounded_rectangle([bx, by, bx + bw, by + 22], radius=11,
                            fill=(225, 218, 208, 255))
        d.rounded_rectangle([bx, by, bx + int(bw * p), by + 22], radius=11,
                            fill=OR + (255,))
    # Pièce reçue mise en avant en fin de scène.
    if t > 6.0:
        p = ease(clamp01((t - 6.0) / 0.6))
        frac = 0.08 if portrait else 0.62
        surligner(img, (x + int(w * 0.04), y + int(h * frac),
                        int(w * 0.92), int(h * (0.84 if portrait else 0.34))),
                  alpha=int(255 * p))
    bandeau_sous_titre(img, 2, t, portrait)
    return img


def scene_4(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), CREME)
    entete(img, portrait)
    if portrait:
        # Composition pensée 9:16 : pièce en haut, valeurs extraites en bas.
        facture = crop("revue", (240, 255, 745, 640))
        valeurs = crop("revue", (720, 230, 1345, 480))
        carte_capture(img, facture, (90, 200, 900, 640))
        carte_capture(img, valeurs, (60, 880, 960, 430))
        # Les trois montants s'allument l'un après l'autre.
        for i, cue in enumerate((0.7, 1.95, 3.74)):
            if t > cue:
                surligner(img, (80 + i * 310, 1120, 292, 120))
    else:
        cap = crop("revue", (210, 70, 1390, 813))
        box = zone_capture(portrait)
        box = carte_capture(img, cap, box)
        # Masquer le badge confiance en haut à droite.
        ImageDraw.Draw(img).rounded_rectangle(
            [box[0] + int(box[2] * 0.825), box[1] + int(box[3] * 0.04),
             box[0] + int(box[2] * 0.972), box[1] + int(box[3] * 0.09)],
            radius=16, fill=(244, 239, 236))
        x, y, w, h = box
        for i, cue in enumerate((0.7, 1.95, 3.74)):
            if t > cue:
                surligner(img, (x + int(w * (0.475 + i * 0.145)),
                                y + int(h * 0.405), int(w * 0.135), int(h * 0.09)))
    bandeau_sous_titre(img, 3, t, portrait)
    return img


def scene_5(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), CREME)
    entete(img, portrait)
    cap = crop("revue", (720, 230, 1355, 813))
    box = (60, 430, 960, 880) if portrait else (430, 140, 1060, 720)
    box = carte_capture(img, cap, box)
    x, y, w, h = box
    # Lignes 334 / 4452 / 401 mises en avant tour à tour.
    for i, (frac, cue) in enumerate(zip((0.44, 0.62, 0.75), (0.7, 2.49, 4.97))):
        if t > cue:
            surligner(img, (x + int(w * 0.04), y + int(h * frac),
                            int(w * 0.92), int(h * 0.12)))
    if t > PHRASE_DEBUTS[4][1]:  # badge Équilibrée, sur le mot
        surligner(img, (x + int(w * 0.71), y + int(h * 0.345),
                        int(w * 0.26), int(h * 0.055)))
    bandeau_sous_titre(img, 4, t, portrait)
    return img


def scene_6(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), CREME)
    entete(img, portrait)
    if portrait:
        haut = crop("correction", (720, 40, 1355, 430))
        carte_capture(img, haut, (90, 190, 900, 560))
        cap = crop("correction", (210, 500, 1355, 813))
        box = carte_capture(img, cap, (50, 800, 980, 420))
    else:
        cap = crop("correction", (210, 430, 1355, 813))
        box = carte_capture(img, cap, (190, 220, 1540, 560))
    x, y, w, h = box
    d = ImageDraw.Draw(img, "RGBA")
    # Le geste filmé : 334 remplacé par 604, puis clic.
    cible = (x + int(w * 0.16), y + int(h * (0.82 if portrait else 0.88)))
    if t > 2.8:
        fy = 0.72 if portrait else 0.79
        surligner(img, (x + int(w * 0.04), y + int(h * fy),
                        int(w * 0.24), int(h * 0.16)))
    if 2.8 < t < 6.8:
        p = ease(clamp01((t - 2.8) / 2.4))
        sx, sy = x + int(w * 0.82), y + int(h * 0.55)
        cx = int(sx + (cible[0] - sx) * p)
        cy = int(sy + (cible[1] - sy) * p)
        d.polygon([(cx, cy), (cx + 34, cy + 52), (cx + 14, cy + 54),
                   (cx + 24, cy + 84), (cx + 8, cy + 92), (cx - 2, cy + 60),
                   (cx - 22, cy + 76)], fill=VERT + (255,), outline=BLANC)
    if t > 4.9:
        # Pastille 334 → 604, chiffres de la capture et du storyboard.
        pw, ph = 430, 110
        px, py = W // 2 - pw // 2, (1330 if portrait else 770)
        if not portrait:
            py = 150
        d.rounded_rectangle([px, py, px + pw, py + ph], radius=24, fill=VERT + (248,))
        texte_centre(img, "334", W // 2 - 130, py + 26, 56, color=BLANC,
                     serif=False, bold=True)
        texte_centre(img, "604", W // 2 + 130, py + 26, 56, color=OR,
                     serif=False, bold=True)
        d.line([W // 2 - 52, py + 55, W // 2 + 38, py + 55], fill=OR + (255,), width=7)
        d.polygon([(W // 2 + 38, py + 40), (W // 2 + 66, py + 55),
                   (W // 2 + 38, py + 70)], fill=OR + (255,))
    if t > 6.4:  # onde du clic, prépare Onde de clic
        p = clamp01((t - 6.4) / 1.4)
        r = int(40 + p * 420)
        d.ellipse([cible[0] - r, cible[1] - r, cible[0] + r, cible[1] + r],
                  outline=OR + (int(255 * (1 - p)),), width=10)
    bandeau_sous_titre(img, 5, t, portrait)
    return img


def scene_7(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), CREME)
    entete(img, portrait)
    if portrait:
        if t < PHRASE_DEBUTS[6][1]:
            haut = crop("grand_livre", (30, 180, 900, 700))
            bas = crop("grand_livre", (850, 300, 1570, 813))
        else:
            name = "rappro_suggestion" if t < 6.4 else "rappro_fait"
            haut = crop(name, (30, 180, 900, 700))
            bas = crop(name, (850, 300, 1570, 813))
        carte_capture(img, haut, (70, 190, 940, 600))
        box = carte_capture(img, bas, (90, 820, 900, 700))
        x, y, w, h = box
        surligner(img, (x + int(w * 0.04), y + int(h * 0.06),
                        int(w * 0.92), int(h * 0.72)))
    elif t < PHRASE_DEBUTS[6][1]:
        cap = crop("grand_livre", (30, 55, 1570, 760))
        box = carte_capture(img, cap, zone_capture(portrait))
        x, y, w, h = box
        if t > 1.4:
            surligner(img, (x + int(w * 0.05), y + int(h * 0.52),
                            int(w * 0.55), int(h * 0.30)))
    else:
        # Suggestion puis ligne rapprochée : deux captures du dossier pilote.
        name = "rappro_suggestion" if t < 6.4 else "rappro_fait"
        cap = crop(name, (30, 55, 1570, 760))
        box = carte_capture(img, cap, zone_capture(portrait))
        x, y, w, h = box
        surligner(img, (x + int(w * 0.56), y + int(h * 0.38),
                        int(w * 0.41), int(h * 0.38)))
    bandeau_sous_titre(img, 6, t, portrait)
    return img


def scene_8(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    if (W, H) not in _fond_cache:
        fond = crop("accueil", (0, 55, 1600, 813)).resize((W, H), Image.LANCZOS)
        flou = fond.filter(ImageFilter.GaussianBlur(18))
        _fond_cache[(W, H)] = Image.blend(
            flou, Image.new("RGB", (W, H), CREME), 0.72)
    img = _fond_cache[(W, H)].copy()
    entete(img, portrait)
    cartes = SCENES[7]["textes"]
    for i, texte in enumerate(cartes):
        p = ease(clamp01((t - PHRASE_DEBUTS[7][i]) / 0.7))
        if p <= 0:
            continue
        if portrait:
            cw, ch = 900, 330
            cx, cy = W // 2, 480 + i * 390
        else:
            cw, ch = 520, 430
            cx, cy = 360 + i * 600, 500
        cy += int((1 - p) * 90)
        d = ImageDraw.Draw(img, "RGBA")
        d.rounded_rectangle([cx - cw // 2, cy - ch // 2, cx + cw // 2, cy + ch // 2],
                            radius=30, fill=BLANC + (int(255 * p),))
        d.rectangle([cx - cw // 2, cy - ch // 2, cx - cw // 2 + 12, cy + ch // 2],
                    fill=OR + (int(255 * p),))
        taille = 58 if portrait else 46
        nb = len(wrap(d, texte, font(taille, serif=True, bold=True), cw - 110))
        texte_centre(img, texte, cx, cy - nb * int(taille * 1.18) // 2, taille,
                     color=VERT, serif=True, bold=True, max_w=cw - 110,
                     alpha=int(255 * p))
    bandeau_sous_titre(img, 7, t, portrait)
    return img


def scene_9(t, portrait):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    img = Image.new("RGB", (W, H), VERT)
    cy = 640 if portrait else 330
    texte_centre(img, "Ohada", W // 2, cy - 190, 150, color=BLANC,
                 serif=True, bold=True)
    d = ImageDraw.Draw(img, "RGBA")
    d.rectangle([W // 2 - 90, cy - 10, W // 2 + 90, cy - 3], fill=OR + (255,))
    texte_centre(img, SCENES[8]["textes"][0], W // 2, cy + 60, 72,
                 color=BLANC, serif=True, max_w=W - 160)
    texte_centre(img, SCENES[8]["textes"][1], W // 2, cy + 250, 64,
                 color=CREME, serif=True, max_w=W - 160)
    # Bouton or du storyboard.
    bw, bh = 640, 118
    bx, by = W // 2 - bw // 2, cy + 440
    p = ease(clamp01((t - PHRASE_DEBUTS[8][1]) / 0.7))
    if p > 0:
        d.rounded_rectangle([bx, by, bx + bw, by + bh], radius=59,
                            fill=OR + (int(255 * p),))
        texte_centre(img, "Pilote sur dossier fictif", W // 2, by + 32, 46,
                     color=VERT, serif=False, bold=True, alpha=int(255 * p))
    bandeau_sous_titre(img, 8, t, portrait)
    # Fondu au noir, 12 images à 30 i/s.
    if t > SCENES[8]["duree"] - 12 / FPS:
        p = clamp01((t - (SCENES[8]["duree"] - 12 / FPS)) / (12 / FPS))
        img = Image.blend(img, Image.new("RGB", (W, H), (0, 0, 0)), p)
    return img


SCENE_FUNCS = [scene_1, scene_2, scene_3, scene_4, scene_5,
               scene_6, scene_7, scene_8, scene_9]


# ------------------------------------------------------------ transitions
# Les 8 transitions du storyboard, nommées et identifiables.

def _fondu(a, b, p):
    return Image.blend(a, b, ease(p))


def pile_vers_feuille(a, b, p):
    """Sc. 1→2 : la pile se comprime en une feuille, match cut."""
    W, H = a.size
    h = max(8, int(H * (1 - ease(p) * 0.92)))
    flat = a.resize((W, h), Image.LANCZOS)
    out = b.copy()
    out.paste(flat, (0, (H - h) // 2))
    return _fondu(out, b, clamp01((p - 0.55) / 0.45))


def iris_sur_le_mot(a, b, p):
    """Sc. 2→3 : ouverture en iris depuis le mot « décidez »."""
    W, H = a.size
    r = int(ease(p) * math.hypot(W, H) * 0.62)
    mask = Image.new("L", (W, H), 0)
    ImageDraw.Draw(mask).ellipse([W // 2 - r, H // 2 - r, W // 2 + r, H // 2 + r],
                                 fill=255)
    out = a.copy()
    out.paste(b, (0, 0), mask)
    return out


def zoom_through_vignette(a, b, p):
    """Sc. 3→4 : la vignette grandit jusqu'à remplir le cadre."""
    W, H = a.size
    scale = 0.72 + 0.28 * ease(p)
    nw, nh = int(W * scale), int(H * scale)
    small = b.resize((nw, nh), Image.LANCZOS)
    out = _fondu(a, b, p * 0.55)
    out.paste(small, ((W - nw) // 2, (H - nh) // 2))
    return _fondu(out, b, clamp01((p - 0.6) / 0.4))


def valeurs_qui_voyagent(a, b, p):
    """Sc. 4→5 : les trois montants glissent vers le tableau d'écriture."""
    out = _fondu(a, b, p)
    d = ImageDraw.Draw(out, "RGBA")
    W, H = a.size
    for i, montant in enumerate(("75 000", "13 500", "88 500")):
        q = ease(clamp01(p * 1.25 - i * 0.12))
        x = int(W * 0.30 + q * W * 0.34)
        y = int(H * (0.42 + i * 0.09) + math.sin(q * math.pi) * -46)
        d.rounded_rectangle([x - 118, y - 42, x + 118, y + 42], radius=18,
                            fill=VERT + (235,))
        texte_centre(out, montant, x, y - 27, 44, color=OR, serif=False, bold=True)
    return out


def carte_qui_se_retourne(a, b, p):
    """Sc. 5→6 : demi-tour sur l'axe vertical."""
    W, H = a.size
    if p < 0.5:
        w = max(8, int(W * (1 - ease(p * 2))))
        src = a
    else:
        w = max(8, int(W * ease((p - 0.5) * 2)))
        src = b
    squeezed = src.resize((w, H), Image.LANCZOS)
    out = Image.new("RGB", (W, H), CREME)
    out.paste(squeezed, ((W - w) // 2, 0))
    return out


def onde_de_clic(a, b, p):
    """Sc. 6→7 : wipe circulaire depuis le clic."""
    W, H = a.size
    cx, cy = int(W * 0.30), int(H * 0.72)
    r = int(ease(p) * math.hypot(W, H) * 0.75)
    mask = Image.new("L", (W, H), 0)
    ImageDraw.Draw(mask).ellipse([cx - r, cy - r, cx + r, cy + r], fill=255)
    out = a.copy()
    out.paste(b, (0, 0), mask)
    d = ImageDraw.Draw(out, "RGBA")
    d.ellipse([cx - r, cy - r, cx + r, cy + r],
              outline=OR + (int(255 * (1 - p)),), width=12)
    return out


def filet_or(a, b, p):
    """Sc. 7→8 : les lignes se compriment en un trait or qui balaie."""
    W, H = a.size
    out = _fondu(a, b, clamp01((p - 0.25) / 0.75))
    d = ImageDraw.Draw(out, "RGBA")
    x = int(ease(p) * W)
    d.rectangle([0, H // 2 - 5, x, H // 2 + 5], fill=OR + (255,))
    d.rectangle([max(0, x - 90), 0, x, H], fill=OR + (70,))
    return out


def empilement_de_cartes(a, b, p):
    """Sc. 8→9 : les cartes se rangent en pile puis s'effacent."""
    W, H = a.size
    out = _fondu(a, b, clamp01((p - 0.35) / 0.65))
    d = ImageDraw.Draw(out, "RGBA")
    for i in range(3):
        q = ease(clamp01(p * 1.3 - i * 0.15))
        cw, ch = int(W * 0.62), int(H * 0.16)
        cx = W // 2 + int((i - 1) * 130 * (1 - q))
        cy = int(H * 0.42) + int((i - 1) * 150 * (1 - q))
        d.rounded_rectangle([cx - cw // 2, cy - ch // 2, cx + cw // 2, cy + ch // 2],
                            radius=26, outline=OR + (int(220 * (1 - q)),), width=5)
    return out


TRANSITIONS = [pile_vers_feuille, iris_sur_le_mot, zoom_through_vignette,
               valeurs_qui_voyagent, carte_qui_se_retourne, onde_de_clic,
               filet_or, empilement_de_cartes]
TRANSITION_DUREE = 0.42  # 250-450 ms, règle du storyboard


def frame_at(temps: float, portrait: bool) -> Image.Image:
    temps = min(temps, DUREE_TOTALE - 1 / FPS)
    idx = max(i for i, d in enumerate(DEBUTS) if temps >= d)
    local = temps - DEBUTS[idx]
    img = SCENE_FUNCS[idx](local, portrait)
    reste = SCENES[idx]["duree"] - local
    if idx < 8 and reste < TRANSITION_DUREE:
        suivant = SCENE_FUNCS[idx + 1](0.0, portrait)
        img = TRANSITIONS[idx](img, suivant, 1 - reste / TRANSITION_DUREE)
    return img


# ------------------------------------------------------------------ audio

# Bornes des 9 paragraphes de la voix off, relevées par silencedetect
# sur audio/voix-off-fr.mp3 (début, fin de parole, en secondes).
VOIX_SEGMENTS = [
    (0.00, 4.27), (4.92, 8.90), (9.55, 16.36), (17.01, 23.72),
    (24.37, 34.49), (35.14, 40.06), (40.71, 45.78), (46.43, 55.39),
    (56.04, 59.73),
]


def generer_musique(path: Path):
    """Lit musical sobre synthétisé : nappe d'accords, notes basses, ticks."""
    sr = 44100
    n = int(DUREE_TOTALE * sr)
    samples = [0.0] * n
    accords = [(110.0, 164.8, 261.6), (98.0, 146.8, 246.9),
               (87.3, 130.8, 220.0), (110.0, 164.8, 261.6)]

    def ajoute(debut, duree, freq, amp, decay=0.0):
        i0 = int(debut * sr)
        for i in range(int(duree * sr)):
            if i0 + i >= n:
                break
            t = i / sr
            env = min(1.0, t / 0.4, max(0.0, (duree - t) / 0.6))
            if decay:
                env *= math.exp(-t * decay)
            samples[i0 + i] += amp * env * (
                math.sin(2 * math.pi * freq * t)
                + 0.35 * math.sin(4 * math.pi * freq * t))

    for bloc in range(10):
        for freq in accords[bloc % len(accords)]:
            ajoute(bloc * 8, 8.4, freq, 0.045)
    for i in range(3):  # trois notes de basse, scène 2
        ajoute(6.5 + i * 1.7, 1.6, 55.0 * (1 + i * 0.25), 0.16, decay=1.6)
    for i in range(3):  # trois ticks, scène 4
        ajoute(23.2 + i * 1.5, 0.35, 880.0, 0.07, decay=9)
    ajoute(49.5, 1.8, 330.0, 0.09, decay=1.8)   # note qui monte, scène 6
    ajoute(72.4, 4.5, 130.8, 0.11, decay=0.55)  # dernière note, scène 9

    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(sr)
        frames = bytearray()
        for s in samples:
            v = int(max(-1.0, min(1.0, s)) * 32767)
            frames += v.to_bytes(2, "little", signed=True)
        wav.writeframes(bytes(frames))


def construire_audio(workdir: Path) -> Path:
    """Place chaque paragraphe de voix dans sa scène, mixe la musique."""
    musique = workdir / "musique.wav"
    generer_musique(musique)
    voix = AUDIO / "voix-off-fr.mp3"
    inputs = ["-i", str(musique)]
    filtres = ["[0:a]volume=0.55[mus]"]
    labels = ["[mus]"]
    for i, (debut, fin) in enumerate(VOIX_SEGMENTS):
        inputs += ["-i", str(voix)]
        duree_voix = fin - debut
        place = DEBUTS[i] + 0.7
        # Accélère à peine si la parole dépasse la scène (sc. 2 et 8).
        tempo = max(1.0, duree_voix / (SCENES[i]["duree"] - 1.1))
        filtres.append(
            f"[{i + 1}:a]atrim=start={debut}:end={fin},asetpts=PTS-STARTPTS,"
            f"atempo={tempo:.3f},adelay={int(place * 1000)}:all=1[v{i}]")
        labels.append(f"[v{i}]")
    filtres.append(
        "".join(labels)
        + f"amix=inputs={len(labels)}:duration=longest:normalize=0,"
          "alimiter=limit=0.92,aresample=44100[aout]")
    sortie = workdir / "audio-mix.wav"
    cmd = ["ffmpeg", "-y", *inputs, "-filter_complex", ";".join(filtres),
           "-map", "[aout]", "-t", str(DUREE_TOTALE), str(sortie)]
    subprocess.run(cmd, check=True, capture_output=True, text=True)
    return sortie


# ------------------------------------------------------------------ rendu

def rendre(portrait: bool, audio: Path, sortie: Path):
    W, H = (1080, 1920) if portrait else (1920, 1080)
    cmd = ["ffmpeg", "-y",
           "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W}x{H}",
           "-r", str(FPS), "-i", "-",
           "-i", str(audio),
           "-c:v", "libx264", "-preset", "veryfast", "-crf", "27",
           "-pix_fmt", "yuv420p", "-profile:v", "high",
           "-c:a", "aac", "-b:a", "128k", "-ar", "44100", "-ac", "2",
           "-movflags", "+faststart", "-t", str(DUREE_TOTALE),
           str(sortie)]
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE,
                            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    total = DUREE_TOTALE * FPS
    try:
        for f in range(total):
            img = frame_at(f / FPS, portrait)
            proc.stdin.write(img.tobytes())
            if f % (FPS * 10) == 0:
                print(f"  {sortie.name} : {f // FPS}s/{DUREE_TOTALE}s",
                      file=sys.stderr)
    finally:
        proc.stdin.close()
    err = proc.stderr.read().decode()
    if proc.wait() != 0:
        raise RuntimeError(f"ffmpeg a échoué pour {sortie} :\n{err[-3000:]}")


def apercu(workdir: Path):
    """Une image par scène et par format, pour vérification à l'œil."""
    workdir.mkdir(parents=True, exist_ok=True)
    for portrait, nom in ((True, "9x16"), (False, "16x9")):
        frames = []
        for i in range(9):
            t = DEBUTS[i] + SCENES[i]["duree"] * 0.62
            img = frame_at(t, portrait)
            img.save(workdir / f"scene-{i + 1}-{nom}.png")
            frames.append(img.resize((360, 640) if portrait else (640, 360),
                                     Image.LANCZOS))
        cols = 3
        rows = 3
        fw, fh = frames[0].size
        sheet = Image.new("RGB", (cols * fw, rows * fh), BLANC)
        for i, fr in enumerate(frames):
            sheet.paste(fr, ((i % cols) * fw, (i // cols) * fh))
        sheet.save(workdir / f"contact-{nom}.jpg", quality=88)
        print(workdir / f"contact-{nom}.jpg")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--preview", action="store_true",
                        help="rend seulement les images de contrôle des 9 scènes")
    parser.add_argument("--workdir", type=Path, default=ROOT / ".work")
    args = parser.parse_args()
    args.workdir.mkdir(parents=True, exist_ok=True)
    if args.preview:
        apercu(args.workdir / "apercu")
        return
    RENDU.mkdir(parents=True, exist_ok=True)
    audio = construire_audio(args.workdir)
    rendre(True, audio, RENDU / "ohada-pilote-9x16.mp4")
    rendre(False, audio, RENDU / "ohada-pilote-16x9.mp4")
    for f in sorted(RENDU.glob("*.mp4")):
        print(f"{f} : {f.stat().st_size / 1e6:.2f} Mo")


if __name__ == "__main__":
    main()
