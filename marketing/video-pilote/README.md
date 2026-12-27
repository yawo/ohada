# Vidéo pilote — motion graphics (issue #183)

Vidéo d'approche pour un cabinet comptable pilote à Lomé, à partir du
storyboard v1 (`storyboard.md`, source de vérité : 9 scènes, textes exacts,
8 transitions nommées, palette). Données 100 % fictives, dossier de démo
`ohada-tg-demo-pilote`. Diffusion décidée le 27/12 : fichier WhatsApp
(MP4 < 16 Mo), voix off française de synthèse générée avant le rendu et
versionnée avec le projet — le rendu n'appelle aucun service externe.

## Livrables

| Fichier | Format | Durée | Poids |
|---|---|---|---|
| `rendu/ohada-pilote-9x16.mp4` | 1080×1920, H.264, AAC | 80,0 s | 2,85 Mo |
| `rendu/ohada-pilote-16x9.mp4` | 1920×1080, H.264, AAC | 80,0 s | 2,76 Mo |

Les deux MP4 font moins de 10 Mo : ils sont committés dans `rendu/`
(règle de l'issue respectée) et régénérables ci-dessous.
Même montage dans les deux formats, recadrage 9:16 composé (captures
empilées), pas un letterbox. Sous-titres brûlés, lisible sans son.

## Rendu depuis un clone propre

Prérequis : Python 3.11+, Pillow, ffmpeg (avec libx264), polices Noto
Serif / Noto Sans (repli DejaVu). Aucun compte, aucun secret, aucun appel
externe au rendu.

```bash
cd marketing/video-pilote
python3 -m pip install Pillow   # si absent
python3 src/render.py           # produit rendu/ohada-pilote-{9x16,16x9}.mp4
python3 src/verify.py           # durée, dimensions, codecs, poids
python3 src/render.py --preview # images de contrôle des 9 scènes (2 formats)
```

Versions utilisées pour les rendus livrés : Python 3.12, Pillow 10.2,
ffmpeg 9.1, 30 images/s, H.264 CRF 27 (preset veryfast), AAC 128 kbit/s.

## Projet

- `storyboard.md` — storyboard v1 committé tel quel.
- `captures/` — 11 captures du dossier fictif (1600×813). Cadrage sous les
  barres de navigation anglaises (« Ledger » / « Upload ») et badge
  « Copilot (Phase 3) » hors champ, sans modifier l'application.
- `audio/voix-off-fr.mp3` + `audio/voix-off.txt` — voix de synthèse
  française, générée avant le rendu ; chaque paragraphe est placé dans sa
  scène par `src/render.py` (bornes relevées par `silencedetect`).
  Le lit musical est synthétisé par le script (aucun fichier externe).
- `src/render.py` — le montage : 9 scènes, les 8 transitions du storyboard
  en fonctions nommées (`pile_vers_feuille`, `iris_sur_le_mot`,
  `zoom_through_vignette`, `valeurs_qui_voyagent`,
  `carte_qui_se_retourne`, `onde_de_clic`, `filet_or`,
  `empilement_de_cartes`), sous-titres brûlés, mixage audio, encodage.
  Outil alternatif à Remotion, accepté par l'issue : projet source
  réouvrable et commande de rendu ci-dessus.
- `src/verify.py` — contrôle des critères poids/codecs/durée.

## Notes

- La capture de rapprochement peut encore changer (#184) : remplacer le
  PNG dans `captures/` et relancer le rendu, le montage ne fige rien
  d'autre dessus.
- Aucun fichier dans `.github/workflows/` : pas de job CI vidéo.
- Aucune modification du code applicatif.
