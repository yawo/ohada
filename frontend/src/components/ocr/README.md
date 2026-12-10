# src/components/ocr — revue OCR valeurs-seules (issue #63)

- `OcrReview.tsx` : document (GET /documents/{id}/file, jeton porteur)
  + champs extraits côte à côte. Champs sous le seuil du tenant en
  ambre. Affiche e_invoice, attestation TG, `quality.flags` et
  `totals.arithmetic_consistent`.
- `ConfidenceBadge.tsx` : distingue une suggestion IA (badge +
  confiance bp + rang Top-5) d'une valeur confirmée.

Pas d'overlay de bounding boxes et aucune coordonnée simulée : le
schéma d'extraction v1 ne porte aucune position (décision #42,
reporté au schéma v2). Le viewer est prêt pour l'overlay quand le
schéma v2 arrivera.
