# Dossier sourcé — Country Pack `tg-2026-v1` vs sources officielles Togo (OTR)

> **Statut : brouillon de travail, pour validation par un expert-comptable local.**
> Sources consultées le 22 décembre 2026. **Aucune règle n'est validée par ce
> dossier** : il confronte le pack draft `tg-2026-v1` aux sources officielles
> togolaises (OTR) et liste les écarts à trancher. Décision au 22 décembre 2026 :
> aucun changement de code ni de règle avant cette validation ; les corrections
> éventuelles passeront par une nouvelle version du pack, sans muter
> `tg-2026-v1`. Référence : #114 (gate pilote Togo).
>
> **Note de mise à jour du 23 décembre 2026 (#134) :** ce dossier reste la
> photographie datée du 22 décembre 2026 de l'état du pack `tg-2026-v1`.
> Depuis, la PR #134 a marqué les 7 mappings TVA TG du pack `tg-2026-v2`
> comme vérifiés, sur confirmation écrite d'un expert-comptable togolais
> datée du 23 décembre 2026 (référencée ici, lettre non reproduite dans ce
> dépôt), et ajouté les comptes 4453 et 4454 au catalogue SYSCOHADA.
> Le branchement du routeur d'ingestion qui restait alors a été fusionné
> le même jour via #137 (`d7046dd`) et #111 est clôturée : le routeur
> exploite les mappings 4453/4454 quand le pack résolu les porte
> (4453 pour le transport facturé séparément, charges 61 ; 4454 pour les
> services extérieurs et autres charges, charges 62/63).
> `tg-2026-v2` reste un brouillon (`draft`) et `tg-2026-v1` reste le pack
> de production : le déploiement de l'index n'est pas une bascule fiscale. Les sections ci-dessous décrivent l'état au 22 décembre,
> sauf les précisions explicitement datées du 23 décembre.

**Date d'accès aux sources : 22 décembre 2026.**
**Objet :** confronter le pack brouillon `tg-2026-v1` (yawo/ohada, `country-packs/tg/tg-2026-v1/`, version 1.0.0, `status: draft`, `effective_from: 2026-01-01`, `expert_validation: null`, hash `sha256:83146f12…5ad4c`) aux textes officiels togolais, pour validation par un expert-comptable local. **Ce dossier ne valide aucune règle** : il liste ce qui est conforme sur la valeur, ce qui diverge, et ce qui reste non vérifiable. Aucun code n'a été modifié.

## Constat transversal (avant le détail)

- Le pack contient **7 règles** : 1 marquée `verified: true` (taux TVA), **6 `verified: false`**.
- **Aucune règle n'a de `source_url`, aucune n'a de `effective_from`/`effective_to`.** C'est l'écart de provenance principal : même quand la valeur est juste, le pack ne permet pas de prouver depuis quand elle s'applique, ni de résoudre une facture datée d'avant 2025/2026.
- Le pack v1 **ne contient pas de mappings de comptes TVA** (`chart_overrides: null`, pas de `vat_account_mappings.yaml`) : les comptes 4441/4449/4451–4454 vivent dans le pack **v2** (`tg-2026-v2`, brouillon non activé ; au 22 décembre tous `verified: false`, depuis le 23 décembre les 7 mappings TG sont vérifiés via #134, voir note en tête). Section 8 ci-dessous les couvre quand même, car la proposition d'écriture les utilise.
- `filing_calendars: null` : aucune échéance dans le pack (section 9).

## Tableau de synthèse

| Règle pack | Valeur pack | Verdict | Écart principal |
|---|---|---|---|
| TG_VAT_STANDARD | 18 % unique, `verified: true` | **Conforme (valeur)** | Provenance interne (CLAUDE.md), pas de source officielle ni dates ; exonérations art. 180 absentes |
| TG_VAT_TURNOVER_THRESHOLD | 100 000 000 XOF, non vérifié | **Conforme (valeur), incomplet** | Source : CA strictement supérieur à 100 M depuis le 01/01/2025 (circulaire OTR n° 001/2025/OTR/CG/CI du 14/01/2025), hors assujettissement de plein droit ; c'est l'encodage du comparateur dans le YAML v1 (`verified: false`) qui reste à traiter ; professions sans seuil incomplètes ; transition 60→100 M et option volontaire absentes du pack ; pas de date d'effet (1er janv. 2025) |
| TG_FEC_REQUIREMENTS | QR, n° unique, empreinte, non vérifié | **Non vérifiable / prématuré** | Constat daté du 22 décembre 2026, limité aux sources consultées : FEC créée par LF2026 art. 62 LPF, aucune date d'entrée en vigueur ni modalité d'application trouvée dans ces sources ; facture normalisée papier (art. 64) citée par le texte lu ; mentions QR/empreinte non confirmées par un texte officiel lu |
| TG_WITHHOLDING_ART99_3 | 3 % attestation valide | **Conforme (taux)** | Base de calcul, champ BNC/intermédiaires, dispense DGE, échéance absents |
| TG_WITHHOLDING_ART99_5 | 5 % NIF seul | **Conforme (taux)** | Idem ; ancien barème 5/10 % encore en circulation (guide OTR 2020) |
| TG_WITHHOLDING_ART99_20 | 20 % ni attestation ni NIF | **Conforme (taux)** | Idem |
| TG_WITHHOLDING_ART98_NON_RESIDENT | 20 % non-résident | **Conforme (taux), champ incomplet** | Conditions (pas d'installation permanente, débiteur au Togo, services fournis/utilisés au Togo ou non), assiette brute, conventions, échéance absents ; une source secondaire dit 15 % (contradiction) |
| Comptes TVA (v2) 4431/4441/4449/4451/4452/4453/4454 | mappings brouillon au 22 déc. ; 7 mappings vérifiés depuis le 23 déc. (#134) | **Conformes (intitulés SYSCOHADA)** | 4453/4454 ajoutés au catalogue le 23 déc. (#134), routeur branché le 23 déc. (#137) ; 4432/4433 absents ; conditions de déduction non encodées |
| Échéances | absentes du pack | **Manquant** | TVA et retenues art. 99 : 15 du mois suivant ; art. 98 : dans le mois suivant |
| Identifiants | NIF (HITL), pas d'IFU | **Conforme pour le Togo** | IFU = Bénin/Burkina, pas Togo ; format NIF non publié officiellement ; validité attestation 3 mois non encodée |

## 1. TG_VAT_STANDARD — TVA 18 %

- **Pack :** `rate_bp: 1800`, scope « TVA au taux unique », `verified: true`, note : « Le taux unique de 18 % est cite dans CLAUDE.md section 4. »
- **Source officielle :** CGI art. 195 (loi n° 2018-024 du 21 décembre 2018, rédaction loi de finances 2024), consolidation OTR « CGI & LPF mis à jour 2025 ». Texte rapporté : « Le taux de la taxe sur la valeur ajoutée est un taux unique de 18 % applicable à toutes les activités et à tous les produits à l'exception de ceux exonérés en vertu de l'article 180 du présent code. »
- **Verdict : conforme sur la valeur.** Écarts : (a) la seule provenance du pack est interne, pas le texte officiel ; (b) les **exonérations art. 180** (annexe mise à jour par LF2025, plus exonération temporaire LF2026 art. 18 sur aliments/produits d'élevage et pêche locaux) ne sont pas dans le pack — un taux unique sans liste d'exonérés fera proposer 18 % sur des opérations exonérées ; (c) pas de dates d'effet.
- **À valider :** liste d'exonérations applicable au périmètre pilote, traitement des exports et des services numériques non-résidents (LF2026), date d'effet à inscrire.

## 2. TG_VAT_TURNOVER_THRESHOLD — seuil 100 M FCFA

- **Pack :** `amount_xof: 100000000`, non vérifié, scope « professions libérales sans seuil selon la source secondaire ».
- **Sources officielles :** LF2025 (loi n° 2024-007 du 30 décembre 2024) modifiant CGI art. 176/177 ; Cahier fiscal OTR 2025 : « Rehaussement du seuil d'assujettissement à la TVA qui passe de 60 millions à 100 millions de francs CFA. Une circulaire a été prise par le Commissaire général de l'OTR… » ; circulaire OTR n° 001/2025/OTR/CG/CI signée le 14 janvier 2025 ([PDF officiel OTR](https://www.otr.tg/images/2025/PDF/01/CIRCULAIRE-N001-2025-OTR-CG-CI-REHAUSSEMENT-SEUIL-D-ASSUJETTISSEMENT-TAXE-SUR-LA-TVA.pdf)). Art. 177 rapporté : assujetties les personnes « lorsqu'elles réalisent un chiffre d'affaires **supérieur à** cent millions (100 000 000) de francs CFA » ; al. 2 : professions libérales et titulaires de charges et offices assujettis de plein droit quel que soit le CA, ainsi que commissionnaires de transports aériens et maritimes, agents de fret, commissionnaires agréés portuaires, consignataires de navire, professions d'expertise maritime. Effet au 1er jour du mois de franchissement en cours d'année ; maintien 3 exercices consécutifs si le CA repasse sous le seuil. Transition : les entreprises déjà assujetties selon l'ancien seuil de 60 M au 31 décembre 2024 et sous le nouveau seuil restent redevables pendant trois exercices, du 1er janvier 2025 au 31 décembre 2027 ; une sortie anticipée n'est pas automatique, elle passe par une demande de changement de régime auprès du Commissaire des Impôts. À ne pas confondre avec l'option volontaire art. 176 (demande avant le 30 novembre, engagement de 5 ans).
- **Verdict : valeur conforme, règle incomplète.** La règle générale est un chiffre d'affaires strictement supérieur à 100 000 000 FCFA à partir du 1er janvier 2025, hors assujettissement de plein droit, d'après la circulaire OTR n° 001/2025/OTR/CG/CI signée le 14 janvier 2025 ([PDF officiel](https://www.otr.tg/images/2025/PDF/01/CIRCULAIRE-N001-2025-OTR-CG-CI-REHAUSSEMENT-SEUIL-D-ASSUJETTISSEMENT-TAXE-SUR-LA-TVA.pdf)) et le recoupement documenté dans #134, confirmation écrite de l'expert-comptable togolais du 23 décembre 2026 incluse (référencée, non reproduite). Le caractère strict est dans la source ; ce qui reste à traiter, c'est son encodage dans le YAML v1, où la règle reste `verified: false`. Écarts restants dans le pack : comparateur à encoder dans le YAML v1 ; liste des professions sans seuil réduite aux libérales ; transition et option absentes ; pas de date d'effet 2025-01-01 — une facture 2024 serait jugée au mauvais seuil.
- **Contradiction en circulation :** des sources secondaires affichent encore 60 M (ancien seuil). Ne pas les utiliser.
- **À valider :** encodage du comparateur strict dans le YAML v1, périmètre exact des professions de plein droit, règles transitoires applicables au dossier pilote (dont la demande de changement de régime pour une sortie anticipée).

## 3. TG_FEC_REQUIREMENTS — facture électronique certifiée

- **Pack :** scope « FEC: QR code, numero unique, empreinte; calendrier par categorie non confirme », non vérifié.
- **Sources :** LF2026 (loi n° 2025-002 du 31 décembre 2025) réécrit LPF art. 62 : « Tout redevable de la taxe qui livre des biens ou rend des services à un autre redevable… doit lui délivrer une facture électronique certifiée » ; et « Dans l'attente de la mise en œuvre effective de la facture électronique certifiée, la facture normalisée sur support papier continue d'être utilisée conformément aux dispositions de l'article 64 ». Constat daté du 22 décembre 2026, limité aux sources consultées pour ce dossier (dernière vérification sourcée lue : 6 novembre 2026) : aucune date de démarrage, aucun format technique et aucune plateforme n'y ont été trouvés ; le texte lu renvoie les modalités à des arrêtés du ministre des Finances. Dans ces mêmes sources, l'OTR a présenté la réforme aux entreprises (septembre–octobre 2026) sans calendrier par catégorie publié. Ce constat ne conclut pas à l'absence de textes d'application au-delà des sources consultées.
- **Règle citée par le texte lu, dans l'attente de la mise en œuvre effective de la FEC : facture normalisée papier**, LPF art. 64 : numéro en série ininterrompue, vignette modèle administration, NIF, date, nom/raison sociale, adresse géographique, RCCM du fournisseur, nature et objet, prix HT, taux et montant de taxe ou mention « exonéré », total dû ; non-assujetti : mention « NE FACTURE PAS LA TVA » (arrêté n° 092/MEF/OTR/CG/CI du 11 mai 2018). Dépliant OTR TVA (ancien site, seuil 60 M périmé) confirme les mentions.
- **Verdict : non vérifiable en l'état au 22 décembre 2026 sur les sources consultées, et dangereux si encodé comme exigence actuelle.** QR code et empreinte sont annoncés par des sources secondaires, pas confirmés par un texte d'application lu. Sur la base de ce constat daté, bloquer une déduction faute de FEC serait une erreur ; ignorer la facture normalisée/vignette serait l'erreur inverse.
- **À valider :** statut exact au jour du pilote (arrêtés publiés ?), mentions exigées pour la déduction, calendrier par catégorie dès publication.

## 4–6. Retenues résidents art. 99 LPF — 3 % / 5 % / 20 %

- **Pack :** trois règles, non vérifiées, base « notamment les honoraires hors taxe » à vérifier.
- **Source officielle :** Cahier fiscal OTR 2025, LF2025 modifiant LPF art. 99 : « Réaménagement de taux de retenue à la source, les sommes versées en rémunération de prestations de services des professions non commerciales (BNC). • 3 % si le bénéficiaire fait valoir une attestation de régularité fiscale en cours de validité ; • 5 % si le bénéficiaire possède un numéro d'identification fiscale ; • 20 % pour les autres. » Champ rapporté (guide OTR 2020, à re-confirmer) : prestations BNC (CGI art. 35) utilisées au Togo, plus intermédiaires banque/paiement, agents d'assurance, courtiers, commissionnaires, mandataires ; retenue opérée par le payeur quel que soit son statut ; dispense possible pour les entreprises DGE selon sources secondaires ; reversement au plus tard le **15 du mois suivant**, avec identité du bénéficiaire et certificats.
- **Verdict : taux conformes depuis LF2025.** Écarts : base de calcul (brut HT ? TTC ?) toujours non tranchée — c'est la note même du pack ; champ d'application et dispense absents ; échéance absente.
- **Contradiction historique :** guide fiscal OTR 2020 : 5 % avec NIF, **10 %** sans. Périmé depuis LF2025 ; toute source reprenant 10 % est à écarter.
- **À valider :** assiette exacte, champ (quelles prestations, quels payeurs), dispense DGE, articulation avec la TVA auto-liquidée le cas échéant, justificatifs à conserver.

## 7. Retenue non-résidents art. 98 LPF — 20 %

- **Pack :** 20 %, non vérifié, « sous réserve des conventions fiscales ».
- **Sources :** LPF art. 98 (consolidation OTR 2025) ; rescrit OTR R1 : retenue sur sommes payées par un débiteur établi au Togo à des personnes relevant de l'impôt sur le revenu sans installation professionnelle permanente au Togo — activité libérale déployée au Togo, droits d'auteur/propriété industrielle ou commerciale, « prestations de toute nature fournies ou utilisées au Togo » ; le rescrit retient que le seul débiteur établi au Togo fonde la retenue, même sans déploiement au Togo. Assiette rapportée : total brut HT encaissé ; taux 20 % ; reversement **dans le mois suivant** le paiement (pas le 15), certificat individuel au bénéficiaire ; imputable sur l'IRPP annuel, non remboursable selon l'article. Auto-liquidation TVA 18 % pour le compte des prestataires non-résidents (guide OTR 2020).
- **Verdict : taux conforme, champ incomplet.** Écarts : conditions et assiette absentes du pack ; conventions (dont UEMOA) non listées.
- **Contradiction :** une source secondaire récente affiche 15 % pour les services non-résidents — incompatible avec art. 98 lu ; à faire trancher par l'expert, ne pas encoder 15 %.
- **À valider :** assiette HT/TTC, champ exact après rescrit, conventions applicables au pilote, cumul retenue + auto-liquidation TVA.

## 8. Comptes TVA SYSCOHADA (pack v2, hors v1)

- **Plan SYSCOHADA révisé** (AUDCIF 2017, en vigueur 1er janvier 2018) : 443 État, TVA facturée (4431 ventes, 4432 prestations de services, 4433 travaux, 4434 production livrée à soi-même, 4435 factures à établir) ; 444 État, TVA due ou crédit (4441 due, 4449 crédit à reporter) ; 445 État, TVA récupérable (4451 immobilisations, **4452 achats, 4453 transport, 4454 services extérieurs et autres charges**, 4455 factures non parvenues, 4456 TVA transférée). Centralisation en fin de période : 443 et 445 soldés par 444. Liquidation : si la TVA collectée (443) dépasse la TVA déductible (445), la différence est une TVA due portée **au crédit du 4441** ; si la TVA déductible dépasse la TVA collectée, la différence est un crédit de TVA à reporter portée **au débit du 4449**.
- **Verdict :** 4441/4449/4451/4452/4431 conformes en intitulé et sens. **Écarts au 22 décembre :** (a) v2 marquait 4453/4454 « nature à confirmer / absents du catalogue » alors que le plan les définit — corrigé le 23 décembre par #134 : libellés exacts confirmés par écrit par l'expert-comptable togolais (4453 TVA récupérable sur transport, charges 61 ; 4454 TVA récupérable sur services extérieurs et autres charges, charges 62/63), comptes ajoutés au catalogue SYSCOHADA et mappings marqués vérifiés. Le branchement du routeur d'ingestion a suivi le 23 décembre via #137 (`d7046dd`, #111 clôturée) : le routeur exploite les mappings 4453/4454 quand le pack résolu les porte, 4453 couvrant le transport facturé séparément ; (b) 4432/4433 absents : une vente de services irait en 4431 ; (c) conditions de déduction non encodées : CGI art. 196–202 (droit à déduction, exclusions art. 197 réécrit par LF2026 — hébergement, restauration, spectacles, voyages, véhicules de tourisme, carburant —, prorata, régularisations, délai jusqu'au 30 avril de l'année suivante) ; (d) remboursement du crédit 4449 vs report : non tranché. Périmètre de la confirmation écrite de l'expert du 23 décembre 2026 (référencée, non reproduite) : elle ne couvre ni les modalités de remboursement du crédit, ni les conditions de déduction, ni la couverture des comptes 4432/4433.
- **Contradiction secondaire :** certaines sources inversent 4453/4454 (transport vs services extérieurs). Le plan et le guide d'application disent 4453 transport, 4454 services extérieurs.
- **À valider :** usage 4432/4433 au pilote, exclusions art. 197 applicables, report/remboursement du crédit, subdivision par période.

## 9. Échéances (absentes du pack)

- TVA : déclaration mensuelle et paiement au plus tard le **15 du mois suivant** (LPF art. 60 et 65), déclaration néant obligatoire, plateforme DIMANA ; conservation des pièces 10 ans (art. 63 rapporté).
- Retenues art. 99 (et loyers art. 100, 8,75 % — absent du pack) : 15 du mois suivant. Art. 98 : dans le mois suivant.
- **Verdict : manquant** (`filing_calendars: null`). À valider : report si le 15 est non ouvré, régimes particuliers (SMT/TPU), pénalités.

## 10. Identifiants : NIF, attestation, IFU

- **NIF** (Numéro d'Identification Fiscale), LPF art. 7 : immatriculation dès le début d'activité, NIF requis sur documents et déclarations, pas de numéro TVA séparé. Format **non publié officiellement** (10 chiffres commençant par 100 observés dans les publications — motif observé, pas une règle). Ne pas encoder de regex stricte sans validation.
- **Attestation de régularité fiscale**, LPF art. 10 (LF2022) : « Sa durée de validité est de trois (03) mois calendaires n'excédant pas l'année civile. » Le pack HITL bloque si périmée, mais la durée de 3 mois n'est pas encodée comme règle datée.
- **IFU : pas un identifiant togolais** (IFU = Bénin, Burkina Faso ; NCC = Côte d'Ivoire, NINEA = Sénégal). Toute mention IFU pour un fournisseur TG est un écart à corriger côté extraction/prompt, pas côté pack.
- **À valider :** format NIF acceptable, contrôle d'existence (pas de lookup public publié), preuve de validité d'attestation à la date de paiement.

## Questions pour l'expert-comptable local

1. Confirmez-vous taux unique 18 % (CGI art. 195) et la liste d'exonérations art. 180 applicable au périmètre pilote, y compris l'exonération temporaire LF2026 ?
2. Seuil 100 M : encodage du « strictement supérieur à » (circulaire OTR n° 001/2025/OTR/CG/CI du 14/01/2025) dans le YAML v1 ? Professions de plein droit exactes ? Transition 01/01/2025–31/12/2027, demande de changement de régime pour sortie anticipée et option art. 176 : comment les encoder sans les confondre ?
3. FEC art. 62 LPF : arrêtés d'application publiés depuis le constat du 22 décembre 2026 ? Date d'effet, catégories, mentions (QR/empreinte) ? En attendant, la facture normalisée art. 64 + vignette conditionne-t-elle la déduction ?
4. Retenues art. 99 : assiette HT ou TTC ? Champ exact, dispense DGE, justificatifs, échéance du 15 confirmée ?
5. Retenue art. 98 : assiette, champ après rescrit R1, conventions, cumul avec auto-liquidation TVA 18 % ? Le 15 % vu en source secondaire a-t-il un fondement ?
6. Comptes : 4453 transport facturé séparément / 4454 services extérieurs confirmés par écrit le 23 décembre 2026, ajoutés au catalogue (#134) et branchés au routeur (#137) ; reste 4432/4433 à utiliser dès le pilote ? Exclusions art. 197 (LF2026) à encoder ? Crédit 4449 : report seul ou remboursement, délais ?
7. Échéances : 15 du mois suivant confirmé pour TVA et art. 99 ? Report jour non ouvré ? Régimes SMT/TPU concernés ?
8. NIF : format et contrôle acceptables ? Attestation : validité 3 mois calendaires confirmée, preuve à la date de paiement ?
9. Dates d'effet à inscrire pour chaque règle (2025-01-01 seuil et art. 99, LF2026 pour art. 62/64/197) et traitement des factures antérieures ?

## Sources consultées (accès 22 décembre 2026)

Officielles / primaires :
0. OTR, circulaire n° 001/2025/OTR/CG/CI signée le 14 janvier 2025, rehaussement du seuil d'assujettissement à la TVA (CA strictement supérieur à 100 M FCFA depuis le 01/01/2025, transition et demande de changement de régime). https://www.otr.tg/images/2025/PDF/01/CIRCULAIRE-N001-2025-OTR-CG-CI-REHAUSSEMENT-SEUIL-D-ASSUJETTISSEMENT-TAXE-SUR-LA-TVA.pdf
1. OTR, Cahier fiscal — principales dispositions de la loi de finances 2025 (loi n° 2024-007) : seuil 60→100 M, art. 99 LPF 3/5/20 %, art. 103. https://anciensite.otr.tg/index.php/fr/documentation/sur-les-impots/code-general-des-impots/599-cahier-fiscal-2025/file.html
2. OTR, dépliant TVA (art. 64 LPF, mentions facture normalisée, arrêté 092/MEF/OTR/CG/CI du 11 mai 2018 ; seuil 60 M périmé). https://anciensite.otr.tg/index.php/fr/documentation/sur-les-impots/derniers-publications/depliant-otr-2020/213-depliant-la-taxe-sur-valeur-ajoutee-tva/file.html
3. OTR, rescrits fiscaux R1 (art. 98 LPF, non-résidents). https://anciensite.otr.tg/index.php/fr/documentation/sur-les-impots/code-general-des-impots/602-rescrits-fiscaux/file.html
4. Ministère des Finances et du Budget, adoption LF initiale 2026 (29 décembre 2025). https://finances.gouv.tg/ladoption-des-lois-de-finances-rectificative-2025-et-initiale-2026-est-un-acte-de-confiance-en-lavenir-du-pays/
5. OTR, vulgarisation loi de finances 2026 (22/28 janvier 2026). https://www.otr.tg/2026/01/28/vulgarisation-de-la-loi-de-finances-exercice-2026/
6. LF2026 texte (loi n° 2025-002 du 31 décembre 2025), PDF ministère des Finances, cité via source secondaire l'ayant lu : https://finances.gouv.tg/wp-content/uploads/2026/01/Loi-de-finances-de-lannee-exercice-2026.pdf

Secondaires (recoupement uniquement, jamais seules à fonder un verdict) :
7. KELPA, TVA au Togo (art. 195/177, 15 du mois, FEC non publiée) — https://getkelpa.com/fiscalite/tva-togo/ ; retenues — https://getkelpa.com/en/tax/withholding-taxes-togo/
8. LookupTax, Togo VAT guidelines / registration / NIF (citations art. 177, 62, 64, circulaire 001/2025) — https://www.lookuptax.com/docs/country/togo-vat-guidelines-indirect-tax ; https://www.lookuptax.com/docs/how-to-register/register-vat-togo ; https://www.lookuptax.com/docs/tax-identification-number/togo-tax-id-guide
9. OpenAccountants, TG VAT / cross-border (art. 196–202, 197 LF2026, 98/99) — https://www.openaccountants.com/skills/tg-vat-gst ; https://www.openaccountants.com/skills/tg-cross-border
10. TogoFirst, déclaration TVA (15 du mois, DIMANA) — https://www.togofirst.com/fr/fiscalite/2010-8737-declaration-de-la-taxe-sur-la-valeur-ajoutee-tva-au-togo-ce-qu-il-faut-savoir
11. Madata, comptes TVA SYSCOHADA / compte 445 (4453 transport, 4454 services extérieurs) — https://madata.africa/fr/blog/comptes-tva-syscohada ; https://madata.africa/fr/syscohada/compte-445-tva-recuperable
12. Almathe, écritures TVA SYSCOHADA (guide d'application OHADA) — https://almathe.net/sitepro/ressources/tva-impots-taxes-comptabilisation-syscohada.html

**Limites :** consolidation CGI/LPF OTR 2025 et texte LF2026 non lus en intégralité en direct (PDF) ; articles cités via cahier fiscal OTR, rescrit OTR et reprises concordantes. Aucune règle du pack ne doit passer `verified: true` sur la seule base de ce dossier : validation écrite de l'expert-comptable local requise, avec source, dates d'effet et reviewer dans le manifeste.
