# Guide de l'expert-comptable

Ce guide s'adresse à l'expert-comptable — et à ses collaborateurs — qui utilise
l'application au quotidien pour tenir la comptabilité de ses clients. Il suit
votre flux de travail réel : recevoir les pièces, les contrôler, comptabiliser,
rapprocher, puis justifier. Il dit aussi, sans détour, ce que l'application ne
fait pas encore et où votre jugement reste irremplaçable.

## 1. Ce qu'est l'application, et ce qu'elle n'est pas

L'application tient une comptabilité conforme au **SYSCOHADA révisé
(AUDCIF 2017)**, en **francs CFA (XOF)**, pour des entreprises de la zone
UEMOA. Deux pays sont pris en charge au départ : la **Côte d'Ivoire** et le
**Togo**. Le pays est attaché à chaque dossier client (le « tenant »), parce
que les règles fiscales — TVA, facture électronique, retenues à la source —
dépendent du pays, alors que le plan comptable OHADA est commun.

Le principe est simple : les pièces justificatives arrivent dans
l'application, une intelligence artificielle les lit et propose une écriture,
et **vous validez**. Quand la confiance est faible, ou quand une règle fiscale
l'exige, rien n'est comptabilisé sans votre décision. Quand tout est clair,
l'écriture peut être validée automatiquement — mais elle reste traçable, et
corrigeable par extourne, comme nous le verrons.

Ce que l'application n'est pas : un substitut à votre signature. Elle prépare,
propose et trace. La responsabilité de l'écriture comptabilisée reste la
vôtre, exactement comme avec un collaborateur qui préparerait les saisies.

### Les écrans, en un coup d'œil

La navigation correspond à vos gestes :

- **Accueil** — point d'entrée.
- **Upload** — envoyer une pièce justificative ou un relevé.
- **Factures / HITL** — la file des pièces qui attendent votre décision.
  « HITL » signifie *human in the loop* : un humain dans la boucle.
- **Ledger** — le journal : consulter les écritures, en saisir, extourner.
- **Rapprochement** — rapprocher les lignes de relevés bancaires et Mobile
  Money des écritures comptabilisées.
- **Clôture** — boucler un mois : contrôles, verrouillage, paquet de remise.
- **Exercice** — déclarer l'exercice, importer les à-nouveaux, clôturer
  ou réouvrir l'exercice.
- **TVA** — déclarer la TVA du mois : registre, report du crédit, dépôt.
- **Compte de résultat** — soldes intermédiaires SYSCOHADA, comparatif N-1
  et contrôles de couverture du plan.
- **Réglages** — les seuils qui décident de ce qui remonte jusqu'à vous.

### Qui peut faire quoi

L'accès se fait par jeton, avec trois niveaux de droits :

- **Lecture seule** (`read`) : consulter, sans rien modifier.
- **Validation** (`hitl`) : envoyer des pièces, approuver, corriger, rejeter,
  extourner, rapprocher. C'est le droit de travail quotidien.
- **Réglages** (`settings`) : clôturer et réouvrir un mois ou un exercice
  (motif obligatoire pour réouvrir), ouvrir un exercice.
- **Administration** (`admin`) : tout ce qui précède, plus le réglage des
  seuils et la rotation des jetons.

Chaque dossier client est isolé des autres : un jeton ne voit que son dossier.
Une tentative d'accès au dossier d'un autre client est refusée, et l'écran le
dit clairement plutôt que d'afficher des données partielles.

## 2. Recevoir les pièces

### Envoyer un document

Dans **Upload**, vous déposez un fichier : **PDF, PNG, JPEG ou WebP, 20 Mio
maximum**. Pour un relevé bancaire ou Mobile Money, vous indiquez en plus le
compte financier concerné, pour que les lignes du relevé soient rattachées au
bon compte.

L'application calcule l'empreinte du fichier dès sa réception. **Le même
fichier envoyé deux fois pour le même client est refusé** : pas de doublon de
document, pas de double extraction, pas de double écriture. C'est une
protection simple, mais elle évite l'erreur la plus fréquente en saisie
décentralisée — la facture envoyée par le client, puis renvoyée par son
assistant.

### Ce qui se passe ensuite

Le traitement suit toujours le même ordre :

1. **Triage** : le document est-il une pièce comptable ? De quel type :
   facture d'achat, facture de vente, relevé bancaire, relevé Mobile Money ?
   Un document qui n'est pas une pièce comptable est écarté, avec le statut
   « ignoré ».
2. **Extraction** : les informations sont lues sur la pièce — fournisseur,
   date, lignes hors taxes, TVA, total TTC, présence du QR code de la facture
   électronique, et ainsi de suite.
3. **Imputation** : l'application propose les comptes les plus plausibles et
   évalue sa propre confiance, ainsi que le risque fiscal.
4. **Décision** : si tout est clair, l'écriture est comptabilisée. Sinon, elle
   part dans votre file HITL, en attente de validation.

Vous pouvez suivre l'avancement de chaque document dans l'écran d'envoi : reçu,
extrait, en attente de validation, comptabilisé, rejeté, ou en erreur. En cas
d'échec de traitement, **le fichier reste enregistré** et le message d'erreur
est conservé : rien ne se perd en silence.

### Une limite à connaître dès maintenant

À ce jour, l'étape qui transforme une facture extraite en écriture proposée
est **différée en production** : elle attend un composant d'imputation qui
n'est pas encore en place. Concrètement, l'envoi, le triage et l'extraction
fonctionnent, les relevés produisent leurs lignes de rapprochement, et les
écritures déjà proposées se valident dans la file HITL — mais ne comptez pas
encore sur une comptabilisation automatique de bout en bout à partir d'un
simple envoi de facture. Nous préférons vous le dire ici plutôt que vous le
découvriez en production.

De même, l'ingestion directe depuis WhatsApp ou par e-mail fait partie de la
vision du produit, mais **n'est pas encore disponible** : aujourd'hui, la
pièce entre par l'écran Upload.

## 3. Contrôler et valider : la file HITL

C'est le cœur de votre travail dans l'application. La file **Factures / HITL**
liste les tâches ouvertes ; un compteur vous indique combien attendent, et il
se rafraîchit tout seul. Vous n'avez pas à recharger la page pour savoir si
une pièce vient d'arriver.

### Pourquoi une pièce arrive jusqu'à vous

Une pièce remonte dans votre file pour l'une de ces raisons :

- **Confiance insuffisante** : l'application n'est pas assez sûre de sa
  lecture ou de son imputation (par défaut, en dessous de 85 %).
- **Montant élevé** : le total TTC dépasse le seuil que vous avez réglé pour
  le dossier (1 000 000 XOF par défaut ; vous pouvez le changer, ou le
  désactiver).
- **Règle fiscale bloquante** : par exemple, en Côte d'Ivoire, une facture
  d'achat soumise à TVA sans facture normalisée électronique (FNE) ni reçu
  normalisé (RNE), alors que le fournisseur n'est pas dans une catégorie
  dispensée ; au Togo, un fournisseur inconnu sans numéro d'identification
  fiscale, ou une attestation de régularité fiscale périmée — auquel cas le
  taux de retenue réduit ne doit pas être appliqué.
- **Règle fiscale non vérifiée** : si la règle applicable n'a pas encore été
  confirmée sur une source officielle, l'application ne l'applique pas en
  silence ; elle vous demande de trancher.

Chaque tâche affiche ses motifs, avec leur gravité : **bloquant** ou simple
**avertissement**. Vous savez donc pourquoi on vous sollicite avant même
d'ouvrir la pièce.

### Relire la pièce

Le détail d'une tâche met côte à côte le document et les valeurs extraites.
Quelques repères pour votre relecture :

- Les champs dont la confiance est **en dessous de votre seuil** sont signalés
  en ambre. C'est là que votre œil doit aller en premier.
- Les **totaux sont contrôlés** : si HT + TVA ne donne pas le TTC lu,
  l'incohérence arithmétique est signalée.
- La présence de la **facture électronique** (QR code FNE en Côte d'Ivoire,
  attestation au Togo) et les **alertes qualité** de l'extraction sont
  affichées explicitement.
- L'imputation proposée montre les **cinq comptes candidats** les plus
  plausibles, leur rang et leur niveau de confiance. Une suggestion de l'IA
  se distingue visuellement d'une écriture confirmée : vous ne confondrez pas
  une proposition avec un fait comptable.

Une limite honnête : la relecture est **en valeurs seules**. L'application
affiche le document et les valeurs lues, mais ne surligne pas encore, sur
l'image, l'endroit exact où chaque valeur a été lue. Votre contrôle se fait
donc en comparant la pièce et les valeurs, comme vous le feriez avec une
saisie d'un collaborateur — sans l'aide d'un surlignage. Si un montant vous
paraît douteux, c'est le document qui fait foi, pas l'extraction.

### Approuver, corriger, rejeter

Trois décisions possibles, et trois seulement :

- **Approuver** : l'écriture proposée est comptabilisée telle quelle.
- **Corriger** : vous modifiez les lignes — compte, montant, tiers, règle
  fiscale — puis validez. La correction est contrôlée avant envoi : montants
  négatifs refusés, équilibre débit/crédit exigé, et le tiers comme la règle
  fiscale d'origine sont préservés si vous ne les touchez pas.
- **Rejeter** : la proposition est écartée. Rien n'est comptabilisé.

Vous pouvez joindre une note à votre décision. Après résolution, l'écran
affiche **l'entrée d'audit enregistrée** : l'action, l'acteur, l'heure et
l'identifiant de l'écriture. Si cette lecture échoue, l'écran le dit et
distingue le résumé de résolution de l'entrée d'audit indisponible — il ne
fait pas semblant.

Point important : si l'écriture est **déjà comptabilisée**, les actions
d'édition et de suppression n'existent pas. On ne modifie pas une écriture
postée ; on la corrige par extourne (voir §4). Même une correction dans la
file HITL, lorsqu'elle porte sur une écriture déjà postée, conserve
l'originale et passe par une extourne suivie d'une nouvelle écriture.

## 4. Le journal : saisir, consulter, extourner

L'écran **Ledger** est votre journal. Vous y consultez les écritures du
dossier, avec leur statut : brouillon, en attente de validation,
comptabilisée, rejetée. Les journaux usuels sont présents dès la création du
dossier — achats (HA), ventes (VE), banque (BQ), caisse (CA), opérations
diverses (OD), à-nouveaux (AN) et Mobile Money (MM) — et restent modifiables
par le cabinet.

### Saisir une écriture

La saisie manuelle suit les règles que vous connaissez :

- **Partie double stricte** : au moins deux lignes, et la somme des débits
  égale exactement la somme des crédits. Une écriture déséquilibrée ne peut
  pas être enregistrée ; le message d'erreur vous dit de combien.
- **Comptes du plan SYSCOHADA uniquement** : un numéro de compte qui n'existe
  pas dans le plan est refusé.
- **Montants en francs CFA entiers** : le XOF n'a pas de décimales, et
  l'application ne manipule que des entiers. Il n'y a donc pas d'erreur
  d'arrondi cachée, pas de centime perdu dans un calcul en virgule flottante.
- **Règle fiscale choisie dans le catalogue** du pays du dossier : les règles
  proposées sont celles en vigueur à la date de l'écriture, et une règle
  **non vérifiée est signalée comme telle** — son usage envoie l'écriture en
  validation humaine plutôt que de l'appliquer en silence. Le contrôle se
  fait côté serveur : ce n'est pas l'écran qui décide si une règle exige votre
  validation, vous ne pouvez pas le contourner par inadvertance.

### Corriger une écriture comptabilisée : l'extourne

C'est la règle que vous attendez, et elle est absolue : **une écriture
comptabilisée (POSTED) ne peut être ni modifiée ni supprimée**. Ni par vous,
ni par l'IA, ni par un administrateur. C'est l'intangibilité des écritures,
appliquée par la base de données elle-même, pas seulement par l'interface.

La correction se fait comme en cabinet : par **extourne**. Le bouton
« Extourner (correction) » crée une écriture exactement inverse — mêmes
lignes, débits et crédits échangés, libellé préfixé `EXT-` — née
comptabilisée, datée du jour, avec une trace dans le journal d'audit.
L'écriture d'origine reste intacte, lisible, et reliée à son extourne. Vous
saisissez ensuite l'écriture de remplacement correcte.

Garde-fous : on n'extourne qu'une écriture comptabilisée ; une écriture déjà
extournée ne peut pas l'être une seconde fois ; une extourne ne peut pas être
extournée à son tour. Ces cas sont refusés avec un message clair, plutôt que
de produire une chaîne d'écritures incohérente.

## 5. Rapprocher : banque et Mobile Money

L'écran **Rapprochement** confronte les lignes des relevés — bancaires et
Mobile Money — aux écritures comptabilisées. C'est là que se joue une grande
partie de la fiabilité du dossier, et c'est là aussi que les opérateurs
Mobile Money compliquent la vie : un paiement Wave, Orange Money ou MTN MoMo
arrive souvent **frais déduits**, et le montant du relevé ne correspond alors
à aucune écriture prise isolément.

### Le parcours d'une ligne de relevé

Chaque ligne importée suit un parcours simple :

- **Non rapprochée** : elle attend.
- **Suggérée** : l'application propose des écritures candidates, classées par
  un score de règles déterministe — montant, date, libellé. Ce n'est pas une
  « confiance IA » vague : ce sont des règles de rapprochement, et la fenêtre
  de dates est réglable par dossier.
- **Rapprochée** : vous avez confirmé le lien avec une écriture comptabilisée.

Vous pouvez aussi **ignorer** une ligne qui ne doit pas être rapprochée.
Seules les écritures **comptabilisées** peuvent être rapprochées : un
brouillon ne suffit pas, et l'application le refuse.

### Répartir un montant : le cas Mobile Money

Quand une ligne de relevé correspond à plusieurs écritures — ou à une
écriture plus des frais d'opérateur — le bouton **« Répartir le montant
(Split) »** ouvre un formulaire de répartition :

- Vous ventilez le montant entre les écritures concernées, choisies parmi les
  suggestions ou ajoutées à la main depuis les écritures comptabilisées. Le
  formulaire est disponible **même si aucune suggestion n'existe** : une
  ligne sans candidat n'est pas une ligne bloquée.
- Sur une ligne Mobile Money, un champ **frais** apparaît (« Frais Wave
  (XOF) » pour Wave). Vous saisissez les frais de l'opérateur séparément du
  principal, comme il se doit : le principal relève des instruments de
  monnaie électronique (comptes 55x), les frais sont des charges de services
  bancaires et assimilés (6317 pour les frais d'instruments de monnaie
  électronique). **Les deux ne sont jamais mélangés.**
- Vous pouvez **séparer les frais seuls**, sans rapprocher le principal tout
  de suite — par exemple si l'écriture correspondante n'est pas encore
  comptabilisée. La ligne reste alors en attente pour le principal, et les
  frais forment leur propre ligne, à rapprocher ensuite vers le compte de
  frais.
- Les totaux sont affichés en direct, et la validation est bloquée tant que
  **principal + frais ≠ montant importé**, au franc près.

Trois garanties méritent d'être soulignées, parce qu'elles répondent à des
craintes légitimes :

1. **La ligne importée n'est jamais modifiée.** Son montant et son libellé
   restent ceux du relevé, quoi que vous fassiez. La répartition vit dans des
   enregistrements séparés ; l'écran affiche d'ailleurs « Ligne importée :
   … (inchangée) » sur les lignes rapprochées. Ce que la banque ou
   l'opérateur a écrit reste ce qu'ils ont écrit.
2. **Une double soumission ne crée pas deux lignes de frais.** Un double-clic,
   un renvoi du formulaire, deux onglets ouverts : la deuxième tentative est
   refusée. La garantie est portée par la base de données, pas seulement par
   un bouton désactivé.
3. **Le rapprochement reprend le principal net des frais.** Après avoir
   séparé 250 XOF de frais sur une ligne de −10 000, c'est −9 750 qu'il reste
   à rapprocher — et l'application refuse une ventilation ou un rapprochement
   de −10 000, qui compterait les frais deux fois.

Un mot sur l'ancien mécanisme : il existait une fonction de séparation des
frais qui réécrivait le montant de la ligne importée. Elle n'est plus utilisée
par l'écran de rapprochement. Si vous tombez sur sa trace dans d'anciennes
données, sachez que ses lignes de frais ne sont pas comptées comme des frais
« déjà séparés » au sens ci-dessus, puisque leur montant avait déjà été déduit
de la ligne source.

## La caisse : cahier, arrêtés et rapprochement

L'écran **Caisse** traite l'argent liquide comme la banque et le Mobile
Money, avec le même moteur de rapprochement — pas un second système. Une
caisse est un compte financier rattaché à un compte **57x postable** du
plan (571, 572…) et au journal **CA**. Un même compte 57x ne peut porter
qu'une seule caisse par dossier ; plusieurs caisses sont possibles sur des
comptes 57x distincts (siège, agence…).

### Écrire en caisse

Les mouvements passent par le journal CA, comme les autres écritures : la
ligne principale est portée par le compte 57x de la caisse, et la
politique de revue humaine (HITL) s'applique sans changement. S'il
n'existe aucune caisse rattachée au journal, l'écriture est refusée avec
un message nommé plutôt que comptabilisée dans le vide.

### Le cahier de caisse

Le cahier tenu au comptoir s'importe en **CSV** (date, libellé, montant
signé en XOF entier, référence facultative). L'aperçu ne écrit rien : il
montre les lignes acceptées et les refus, ligne par ligne, avec le numéro
de ligne et la raison — montant nul ou non entier, date invalide,
référence déjà importée. L'import est tout ou rien : un seul refus bloque
le fichier entier, aucun import partiel. Réimporter le même fichier est
refusé par son empreinte. Les lignes importées entrent dans le
rapprochement habituel : suggestions, confirmation, ignorance,
répartition, recalcul après comptabilisation ou extourne. Seule
différence avec la banque : la synchronisation Wave refuse une caisse,
explicitement.

### L'arrêté de caisse

L'arrêté est la photographie du comptage physique à une date : montant
compté, solde théorique lu dans le grand livre (lignes comptabilisées du
compte 57x jusqu'à la date de l'arrêté incluse — jamais déduit du
cahier), écart signé. Un arrêté est **immuable** : ni modification ni
suppression, y compris en base. Une erreur se corrige par un nouvel
arrêté ; les deux restent visibles. Un arrêté dans un mois clos ou hors
exercice est refusé. Des lignes de cahier non rapprochées à la date de
l'arrêté donnent un avertissement tracé, jamais un blocage : l'arrêté
reste possible, l'avertissement reste visible. L'arrêté ne clôture pas
le mois.

### L'écart

L'écart n'est **jamais comptabilisé automatiquement**. Si le cabinet a
choisi ses comptes d'écart — un pour le manque, un pour l'excédent,
postables, distincts du compte de caisse ; aucun compte n'est proposé par
défaut — l'application peut préparer un **brouillon** d'écriture sur le
journal CA : manque au débit du compte de manque et au crédit du 57x,
excédent en sens inverse. La comptabilisation reste un geste explicite,
une seule fois. Sans comptes configurés, l'écart est affiché et signalé,
et aucun brouillon n'est proposé. Le traitement fiscal ou social de
l'écart relève du cabinet, pas de l'application.

## 6. Régler les seuils : décider de ce qui remonte jusqu'à vous

Dans **Réglages**, l'administrateur du dossier ajuste trois seuils :

- **Seuil de montant TTC** : au-delà, la pièce passe par votre file. `0`
  désactive ce seuil.
- **Seuil de confiance** : en dessous, la pièce passe par votre file. Il
  s'exprime en points de base : 8 500 = 85 %.
- **Fenêtre de rapprochement** : le nombre de jours autour de la date d'une
  ligne de relevé dans lequel les suggestions sont cherchées.

Chaque changement de seuil est écrit dans le journal d'audit. Seul le rôle
administrateur peut les modifier ; les autres rôles voient les valeurs sans
pouvoir les changer.

Notre conseil : commencez prudent. Un seuil de confiance élevé et un seuil de
montant bas font remonter beaucoup de pièces — c'est le prix de la confiance
dans l'outil. Vous desserrerez ensuite, dossier par dossier, en connaissance
de cause. L'inverse — découvrir après coup qu'une pièce douteuse a été
comptabilisée sans vous — est le scénario que ces réglages existent pour
éviter.

## Identité fiscale du dossier

Dans **Réglages**, la carte **Identité fiscale** enregistre la situation
TVA du dossier telle que le cabinet la déclare : assujetti, non assujetti,
ou non déclarée tant que rien n'a été saisi. « Non déclarée » n'est pas
« non assujetti » : l'application ne déduit jamais la situation des pièces,
et un dossier ancien reste non déclaré jusqu'à votre saisie. Vous pouvez
ajouter la date d'effet, le NIF du dossier, l'adresse légale et une note ou
un justificatif. Le brouillon en cours de saisie reste distingué de la
valeur enregistrée, et chaque enregistrement est journalisé avec les
valeurs avant et après.

Cette déclaration ne change aucun montant : ni les écritures, ni la
balance, ni les chiffres de l'état TVA. Elle produit des avertissements de
revue — par exemple une pièce portant de la TVA sur un dossier déclaré non
assujetti — et un bandeau sur l'état TVA, pour que vous tranchiez en
connaissance de cause. La date d'effet borne la déclaration : une pièce
antérieure n'est jamais jugée rétroactivement sur une situation à effet
ultérieur. L'identité du dossier et la fiche du tiers sont figées en
instantané à la proposition : la revue, le récapitulatif des retenues et
l'attestation relisent cet instantané, une modification ultérieure des
réglages ou de la fiche ne réécrit pas le passé. Le NIF et l'adresse
légale du dossier figurent sur l'attestation de retenue à la source, avec
le nom du dossier.

## Tiers

L'écran **Tiers** tient les fiches fournisseurs et clients du dossier :
nom, type, NIF, résidence, assujettissement à la retenue à la source et
attestation de régularité (référence et date d'expiration). La fiche est la
référence du cabinet : l'import d'une pièce réutilise la fiche existante —
d'abord par NIF exact (y compris une fiche client portant ce NIF : même
personne morale, réutilisée sans changer son type), puis, pour les fiches
fournisseur, par nom normalisé (casse, accents et espaces ignorés) — sans
jamais écraser un champ que vous avez saisi. Un NIF lu sur une pièce mais
absent de la fiche vous est proposé en revue ; il n'est enregistré que si
vous le validez. Si deux fiches peuvent correspondre, aucune n'est choisie
à votre place : la revue présente les candidates, l'approbation est
bloquée, et votre rattachement explicite de la fiche choisie recalcule la
retenue avant comptabilisation. Un même NIF ne peut pas être porté par
deux fiches du même dossier, y compris en création simultanée. Si un
dossier porte déjà deux fiches avec le même NIF au moment d'une mise à
jour, celle-ci ne démarre pas : la version précédente continue de
servir et vos données restent intactes. Corrigez alors la fiche en
double (retirez ou corrigez son NIF), puis relancez la mise à jour.

En revue, la fiche du tiers s'affiche à côté des faits de la pièce, avec
la situation TVA du dossier. Une divergence de NIF ou de résidence, ou une
attestation au dossier expirée à la date de la pièce, produit un
avertissement. L'attestation est un contrôle de revue seulement : elle ne
change jamais le taux de retenue appliqué. Un NIF déjà porté par un autre
tiers du même dossier est refusé en nommant ce tiers ; les doublons
probables sont signalés dans la liste, sans fusion automatique — c'est au
cabinet de trancher.

## Lettrage tiers et balance âgée

Le **lettrage** rapproche, pour un même tiers et un même compte,
une facture et son règlement : ligne fournisseur au crédit du 401
contre règlement au débit, ligne client au débit du 411 contre
encaissement au crédit. Le sens « facture » vient du solde normal
du compte au catalogue, pas d'un numéro codé en dur. Seules les
écritures comptabilisées (`POSTED`) portant une ligne tiers sont
concernées ; le reste d'une ligne est son montant moins les
affectations actives, et une affectation **partielle** est
possible (acompte, règlement en plusieurs fois) sans jamais
dépasser le reste de l'une des deux lignes.

L'application **propose**, elle ne lettre jamais seule : référence
commune entre libellé de la facture et du règlement d'abord, puis
montant restant égal, sinon plus ancienne facture d'abord. Chaque
suggestion affiche sa règle et son score ; rien n'est écrit sans
votre confirmation explicite (droit **Validation**). Une
affectation touchant un mois clôturé est refusée, mois et dates
nommés : rouvrez le mois si le lettrage doit malgré tout y entrer.
Le **délettrage** exige un motif, est journalisé avec l'acteur et
la date, et ne supprime rien : l'affectation délettrée reste
lisible et le reste des deux lignes est libéré.

L'échéance lue sur la pièce à l'import est conservée de la
proposition à l'approbation ou à la correction. Sans échéance
lisible, aucune date n'est inventée : la référence de facture est
portée dans le libellé de la ligne tiers (pour la suggestion par
référence) et la balance âgée retombe sur la date de pièce en le
signalant.

La **balance âgée** à une date d'arrêté ventile les restes de
factures par tiers et par compte : non échu, 1 à 30 jours, 31 à
60, 61 à 90, plus de 90 jours de retard. Les règlements non
lettrés (avances, trop-perçus) ne sont pas compensés dans les
tranches : ils paraissent à part, et le solde net reste factures
ouvertes moins règlements non lettrés. Les lignes sans tiers —
à rattacher à une fiche pour pouvoir les lettrer — forment une
section séparée, par compte, avec les mêmes tranches. L'export
CSV reprend exactement les mêmes chiffres. Le **relevé de compte
tiers** donne, par compte, le solde d'ouverture, chaque mouvement
comptabilisé avec son solde courant, et le solde de clôture.

Limites à connaître : une ligne sans tiers ne se lettre pas, un
lettrage entre comptes ou tiers différents est refusé, et la
balance âgée à une date passée lit les affectations telles
qu'elles existaient à cette date (un lettrage confirmé plus tard
ne réécrit pas l'arrêté passé).

## 7. Justifier : la piste d'audit
## 7. Boucler un mois : la clôture

L'écran **Clôture** liste les mois du dossier et leur statut (ouvert ou
clôturé). Pour le mois choisi, il affiche les **contrôles** avant remise :

- **Bloquants** — pièces HITL encore ouvertes et écritures non
  comptabilisées (brouillons, en attente) datées dans le mois. Tant qu'il
  en reste, le bouton de clôture est désactivé ; chaque contrôle mène à
  l'écran concerné (Factures / HITL, Grand livre).
- **Avertissements** — lignes de relevé non rapprochées, absence
  d'écriture d'ouverture, mappings TVA du pack non vérifiés, situation
  TVA du dossier non déclarée. Ils n'empêchent pas de clôturer, mais
  chacun doit être **acquitté explicitement** : votre acquittement est
  tracé dans le journal d'audit, avec l'acteur et la date.

La clôture exige le droit **settings**. Une fois le mois clôturé, toute
écriture **datée dans le mois** est refusée — création, approbation ou
correction HITL, rapprochement d'une ligne de relevé du mois — avec le
mois nommé dans le refus. En revanche, **extourner** une écriture d'un
mois clos reste possible : l'extourne est datée du jour, dans le mois
ouvert, et les chiffres du mois clos ne bougent pas. Aucune figure n'est
figée ni copiée : le mois clos rend exactement les mêmes chiffres avant
et après clôture.

Le **paquet du mois** rassemble le manifeste de remise (pack pays et son
empreinte, seuils du dossier, totaux de balance, net de TVA, retenues
par nature, nombre d'écritures, qui a clôturé et quand) et les
téléchargements : balance (CSV), état TVA (CSV), récap des retenues
(CSV) et attestation de retenue par fournisseur présent dans le mois.
Le paquet est disponible avant comme après la clôture, avec les mêmes
chiffres.

Si une pièce tardive doit malgré tout entrer dans un mois clos, un
utilisateur **settings** peut **réouvrir** le mois, avec un motif
obligatoire. La réouverture est auditée (acteur, date, motif) ; après
correction, refermez le mois par le même parcours de contrôles.

## Exercice : ouverture, à-nouveaux et verrou

L'écran **Exercice** déclare l'exercice comptable du dossier : libellé et
bornes que **vous** choisissez. L'écran propose le 1er janvier–31 décembre
de l'année courante, simple proposition modifiable — un exercice long ou
décalé est accepté, l'année ne vient pas du pack pays. Un seul exercice
peut être ouvert par dossier, et les bornes ne peuvent chevaucher aucun
exercice existant, ouvert ou clos : le refus nomme l'exercice en conflit.
L'ouverture exige le droit **settings** et est auditée (acteur, bornes).
Tant qu'aucun exercice n'est déclaré, rien ne change : seul le verrou
mensuel de la Clôture s'applique, et aucune écriture historique n'est
invalidée par la déclaration.

Quand un exercice est ouvert, toute écriture datée **hors de ses bornes**
est refusée, avec l'exercice et la date nommés : création, approbation ou
correction HITL, extourne (datée du jour), rapprochement d'une ligne de
relevé (à sa date de valeur). Ce verrou s'ajoute au verrou mensuel, il ne
le remplace pas. Après clôture de l'exercice, les écritures datées dedans
restent refusées même si le mois est rouvert ; la réouverture de
l'exercice (settings, motif obligatoire, auditée) les rend à nouveau
possibles. Si seuls des exercices clos existent, une écriture datée après
leurs bornes reste possible : l'exercice suivant n'est pas encore
déclaré, mais les bornes closes restent verrouillées.

Les **à-nouveaux sont importés, jamais calculés** : l'application ne
fabrique ni solde d'ouverture ni écriture de clôture. Vous importez un
CSV (UTF-8, séparateur « ; » ou « , » détecté, en-tête
`compte;libelle;debit;credit`, montants entiers XOF sans séparateur de
milliers, une ligne par compte, débit **ou** crédit). L'**aperçu**
n'écrit rien : lignes mappées au plan de comptes, totaux, **écart exact**
si le fichier est déséquilibré — aucune ligne d'équilibrage ni compte
d'attente n'est ajouté — et chaque ligne refusée avec son numéro et son
motif (compte inconnu ou non imputable, montant négatif, à zéro, espaces,
débit et crédit renseignés, compte en double). Un import refusé l'est en
entier, jamais partiellement. Aucun recalcul de TVA ni de retenues : les
soldes déclarés, compte de TVA compris, sont repris tels quels. L'import
crée un **brouillon** daté du premier jour de l'exercice, sur le journal
des à-nouveaux ; vous le comptabilisez explicitement après relecture
(droit **Validation**) — rien n'est comptabilisé sans votre validation.

Un seul à-nouveau par exercice : un second import direct est refusé en
nommant l'écriture existante. Pour corriger, extournez l'écriture
d'à-nouveaux dans le Grand livre, puis importez le nouvel à-nouveau ;
l'ancienne écriture et son extourne restent visibles. Si l'exercice est
clôturé, rouvrez-le d'abord (l'extourne datée du jour y est refusée
sinon). Quand un à-nouveau courant comptabilisé existe, la balance
générale des **États** ajoute les colonnes **Ouverture** et **Solde
final** par compte, avec les totaux d'ouverture en en-tête ; les totaux
de période restent exactement ceux des mouvements, et un compte présent
seulement dans l'à-nouveau y figure avec des mouvements à zéro.

**Clôturer l'exercice** exige que tous les mois intersectant ses bornes
soient déjà clos dans **Clôture** : sinon le refus liste les mois encore
ouverts, sans clôture en masse. L'absence d'à-nouveaux comptabilisés
n'empêche pas de clôturer, mais doit être **acquittée explicitement** ;
l'acquittement, l'acteur et les contrôles du moment sont tracés dans
l'audit. Les contrôles de l'écran mènent à Clôture, au Grand livre et au
Rapprochement. Hors périmètre : bilan, écriture de
clôture calculée, reprise automatique des soldes d'un exercice sur
l'autre, import FEC ou PDF.

## Le compte de résultat

L'écran **Compte de résultat** (sous États) rend les **42 postes** du modèle
SYSCOHADA révisé, système normal — 33 lignes et 9 soldes intermédiaires
(marge commerciale, chiffre d'affaires, valeur ajoutée, excédent brut
d'exploitation, résultat d'exploitation, résultat financier, résultat des
activités ordinaires, résultat hors activités ordinaires, résultat net) —
dans l'ordre du modèle, tous, même à zéro. Il est **calculé, jamais figé** :
chaque affichage relit les écritures comptabilisées de la période, sans
copie ni instantané. Une fois les mois et l'exercice clos, les chiffres —
et le CSV, à l'octet près — sont donc exactement les mêmes avant et après
la clôture.

La convention de signe est unique : le montant d'une ligne est la somme des
(crédit − débit) de ses comptes, un solde est la somme algébrique de ses
lignes. Les ventes sortent positives, les achats négatifs, une variation de
stocks créditrice positive, un déstockage négatif ; un rabais accordé réduit
les ventes, un rabais obtenu réduit les achats. L'écran affiche la **valeur
absolue avec le signe imprimé du modèle** (+ produit, − charge, +/− pour les
postes et soldes pouvant changer de sens), jamais un signe recalculé. Le CSV
(`ref;libelle;net_xof;net_n1_xof`) porte, lui, les montants algébriques
signés, mêmes lignes et mêmes chiffres que l'écran.

Deux modes de période, jamais mélangés. Le mode **Exercice** (défaut :
l'exercice ouvert, sinon le plus récent) borne l'état aux dates de
l'exercice choisi et compare automatiquement à l'exercice précédent — celui
dont la fin précède le début affiché, le plus récent. Sans exercice
précédent, la colonne N-1 reste **vide**, sans zéro trompeur. Deux
avertissements nommés peuvent apparaître : durées différentes entre les deux
exercices (avec les deux durées en mois) et exercice précédent non clos (le
comparatif peut encore bouger). Le mode **Période libre** sert pour un état
intermédiaire ou un dossier sans exercice déclaré : comparatif aux mêmes
dates un an plus tôt, 29 février ramené au 28, et note explicite si la
période sort de tout exercice déclaré.

Les **à-nouveaux sont exclus** des mouvements, quel que soit le mode : ils
reprennent des soldes de bilan, pas le résultat de la période. Si un
à-nouveau porte malgré tout un compte de classe 6, 7 ou 8, un contrôle le
dit, comptes listés, avec un lien vers l'écran Exercice — à corriger avec
le cabinet, jamais absorbé en silence.

Le **contrôle de couverture** est le cœur de l'état. Tout compte de classe
6, 7 ou 8 mouvementé qui ne tombe dans aucune ligne du modèle atterrit dans
un seau nommé « comptes non affectés », montant et comptes affichés, et ce
seau entre dans le résultat net : le **résultat net égale donc toujours le
résultat lu directement dans la balance** sur la même période. Un second
contrôle liste les lignes qu'**aucun compte postable du plan ne couvre**
aujourd'hui (par exemple les variations de stocks 6032/6033 et les
transferts de charges financières 787, absents du plan actuel) : une ligne
à zéro peut alors signifier « compte absent du plan », pas « aucun
mouvement ». Le compte unique 603 du plan est rattaché à la variation de
stocks de marchandises (RB), écart documenté sur la ligne même. Un dossier
en régime **SMT** reçoit un avertissement nommé — le modèle est celui du
système normal — et l'état est calculé quand même, jamais refusé.

Ce qui n'est **pas** fait : ratios, comparaison N-2, budget, PDF officiel,
signature ou dépôt.
Et surtout : la correspondance postes/comptes est reprise du tableau de
correspondance du Journal officiel de l'OHADA, **structure à valider par
l'expert-comptable** — l'écran porte la mention, le modèle est marqué non
vérifié. Aucune règle fiscale n'est touchée par cet état.

## Le bilan

L'écran **Bilan** (dans les états) calcule le bilan SYSCOHADA à
partir des écritures comptabilisées de l'exercice choisi, arrêté à
la fin de l'exercice ou à une date d'arrêté dans un exercice
déclaré. Rien n'est figé ni stocké : un exercice clôturé réaffiche
les mêmes chiffres avant et après la clôture annuelle.

- **Actif** : brut, amortissements et dépréciations, net, et net de
  l'exercice précédent quand il est déclaré.
- **Passif** : net et net précédent, capitaux propres, dettes
  financières, passif circulant, trésorerie-passif.
- **Résultat net de l'exercice (CJ)** : calculé depuis les comptes
  de gestion de l'exercice, jamais lu sur un compte de résultat
  porté ; il égale le résultat net du compte de résultat du même
  exercice.
- **Résultat de l'exercice précédent en attente d'affectation
  (CJ1)** : le résultat reporté par l'à-nouveau d'ouverture,
  présenté juste après CJ. Cette ligne s'ajoute au tableau
  officiel : sans elle, le résultat serait compté deux fois ou le
  bilan ne s'équilibrerait pas. L'affectation du résultat
  (réserves, report à nouveau, dividendes) reste une décision
  d'assemblée, hors de l'application.
- **Équilibre affiché en tête** : actif net, passif net et écart
  éventuel, nommé avec son montant. Aucune ligne d'équilibrage
  n'est jamais inventée.
- **Comptes non affectés** : un compte dont le solde est du côté
  opposé à son poste (client créditeur, banque créditrice,
  fournisseur débiteur) n'est ni forcé ni masqué : il apparaît
  dans un encadré « comptes non affectés » du côté de son signe,
  avec compte et montant, et un contrôle le signale.
- Les amortissements partagés entre plusieurs postes (comptes
  grossiers du plan) sont répartis au prorata des bruts concernés ;
  le total reste exact.

**Limite assumée** : la correspondance postes/comptes du bilan
n'est pas encore validée par un expert-comptable — l'écran et
l'export le disent. Le côté actif vient du tableau officiel de
l'OHADA ; le côté passif suit la correspondance usuelle, la
colonne des comptes étant illisible dans la transcription
publique consultée. Ne déposez pas ce bilan tel quel.

## Les notes annexes

L'écran **Notes annexes** (dans les états) présente les 36 notes du
système normal dans l'ordre officiel, calculées depuis les écritures
comptabilisées de l'exercice choisi (ou d'une période libre). Rien n'est
figé : un exercice clôturé réaffiche les mêmes chiffres, et l'export CSV
porte les mêmes lignes que l'écran.

Chaque note a un statut, jamais un blanc :

- **Calculée** : au moins une ligne non nulle, tableau affiché. Certaines
  lignes sont recoupées avec le bilan ou le compte de résultat du même
  exercice ; si le recoupement diverge, un contrôle nommé
  `NOTE_DIVERGENCE` donne la note, le poste et les deux montants. Rien
  n'est corrigé en silence.
- **« Néant »** : toutes les lignes à zéro. Le mot « Néant » est écrit en
  toutes lettres à l'écran et dans le CSV, jamais un blanc ni un zéro nu.
- **À compléter par le cabinet** : le contenu n'est pas porté par
  l'application (dettes garanties, informations obligatoires, répartition
  du résultat, indicateurs financiers, informations sociales et
  environnementales, tables des codes). Aucun texte n'est inventé ; le
  contrôle `NOTES_A_COMPLETER` liste ces notes.

Un contrôle de couverture liste aussi les lignes qu'aucun compte postable
du plan ne couvre aujourd'hui : une ligne à zéro peut alors signifier
« compte absent du plan », pas « aucun mouvement ». Un dossier en régime
SMT reçoit l'avertissement nommé et les notes sont calculées quand même.

**Limite assumée** : structure à valider par l'expert-comptable, modèle
non vérifié. Les sous-notes officielles (3A–3E, 8A, 15A/15B, 16A–16C,
27A/27B) sont regroupées sous leur numéro principal pour garder une
numérotation continue de 1 à 36.

## Le tableau des flux de trésorerie

L'écran **Flux de trésorerie** (dans les états) calcule le tableau des
flux du système normal sur l'exercice choisi (ou une période libre) :
trésorerie nette à l'ouverture, flux opérationnels, d'investissement et
de financement, variation, trésorerie nette à la clôture. Rien n'est
figé, et l'export CSV porte les mêmes lignes que l'écran.

- **Convention** : débit moins crédit. Un encaissement est positif, un
  décaissement négatif. Le résultat net du tableau est donc l'opposé du
  résultat du compte de résultat, et un contrôle le vérifie.
- **Ouverture** : les à-nouveaux de l'exercice forment la trésorerie
  d'ouverture et ne sont jamais un flux ; sans à-nouveau, ce sont les
  soldes avant la période. Quand un à-nouveau existe, il remplace les
  soldes antérieurs (comme au bilan) pour ne jamais compter deux fois.
- **Bouclages nommés** : la trésorerie de clôture égale la trésorerie
  nette du bilan à la même date, et les trois blocs égalent la variation.
  Tout écart produit un contrôle nommé avec son montant ; aucune ligne
  d'équilibrage n'est jamais inventée. Sans aucun flux, l'écran dit
  « Aucun flux sur l'exercice. »
- **Présentation** : les postes regroupent chaque compte hors trésorerie
  dans exactement un bloc, en variation nette ; la capacité
  d'autofinancement n'est pas isolée en ligne officielle séparée.
  Un dossier SMT reçoit l'avertissement nommé, tableau calculé quand
  même.

**Limite assumée** : structure à valider par l'expert-comptable, modèle
non vérifié. Ne déposez pas ce tableau tel quel.

## Clôturer l'année et reporter le résultat

Dans l'écran **Exercice**, le bloc **Clôture annuelle** prépare le
report vers l'exercice suivant :

1. **Aperçu** : résultat de l'année, lignes proposées pour
   l'à-nouveau N+1 (soldes des comptes de bilan repris du grand
   livre, résultat porté une seule fois sur le compte de bénéfice
   ou de perte), totaux, comptes exclus avec leur raison. L'aperçu
   n'écrit rien.
2. **Conditions nommées** : exercice source clôturé, exercice N+1
   déclaré, ouvert, contigu, sans à-nouveau existant, source non
   vide. Chaque refus dit pourquoi, sans rien créer.
3. **Avertissements à acquitter** : correspondance du bilan non
   vérifiée, comptes non affectés, régime SMT, exercice source
   rouvert après report… Vous cochez chaque avertissement ; la
   génération trace vos acquittements dans l'audit.
4. **Génération** : un brouillon d'à-nouveau daté du premier jour
   de N+1, équilibré au franc, sans ligne à zéro. Rien n'est
   comptabilisé à ce stade.
5. **Comptabilisation** : le bouton habituel poste le brouillon.
   Le bilan N+1 montre alors le résultat reporté en CJ1, et son
   propre résultat en CJ — jamais deux fois.

Aucune écriture de clôture ne solde les comptes de gestion de
l'année N : son compte de résultat reste lisible tel quel. Si
l'exercice source est rouvert après le report, un contrôle le
signale ; la correction passe par l'extourne de l'à-nouveau N+1
puis un nouveau report, jamais par une modification silencieuse.

## La liasse de fin d'exercice

Dans l'écran **Exercice**, sous la clôture annuelle, le bloc
**Liasse de fin d'exercice** rassemble sept documents calculés par le
serveur : bilan, compte de résultat, notes annexes, tableau des flux
de trésorerie, balance générale, état TVA et récapitulatif des
retenues — plus une attestation de retenue par tiers quand il y en a.
Chaque document est, à l'octet près, le CSV de l'écran correspondant ;
la balance et l'état TVA sont désormais produits par le serveur, plus
par le navigateur.

La liasse est **calculée à chaque appel, jamais stockée** : aucun
instantané en base, aucun historique. Elle se génère toujours, même
exercice ouvert — un avertissement le dit, car les chiffres peuvent
encore bouger — et reprend les contrôles de l'exercice sans en faire
des blocages. Un document impossible à produire rend une erreur
nommée, jamais une archive partielle.

Le téléchargement rend une archive `.zip` déterministe (entrées
triées, horodatage figé, sans compression) contenant `manifeste.json`
et les documents sous `documents/`. Le manifeste dit le dossier, le
pays, le régime, l'exercice, la période, le pack pays et son empreinte
de contenu, les seuils du dossier, l'acteur et l'horodatage de
production, la liste des documents avec taille et empreinte SHA-256,
les contrôles et les avertissements. Il ne contient aucun jeton ni
secret.

**Vérifier une empreinte** : `sha256sum documents/bilan.csv` doit
rendre l'empreinte du manifeste pour ce document ; l'empreinte de
l'archive est rendue dans l'en-tête `X-Package-Sha256` au
téléchargement et se vérifie de la même façon sur le fichier `.zip`.
Les empreintes portent le contenu, jamais l'acteur ni l'horodatage :
deux productions du même exercice inchangé donnent les mêmes
empreintes de documents.

Ce que la liasse **n'est pas** : ni PDF officiel, ni DSF, ni format de
dépôt ou de télédéclaration d'un pays, ni signature ou horodatage
qualifié. Le journal des écritures, les immobilisations, la caisse et
les déclarations TVA mensuelles n'y figurent pas. Structure à valider
par l'expert-comptable.

## Déclarer la TVA du mois

L'écran **TVA** (sous États) prépare la déclaration du mois choisi. Elle
est **calculée, jamais figée** : TVA collectée et récupérable ventilée par
nature depuis les écritures comptabilisées du mois — les mêmes chiffres que
l'état TVA des États sur la même période —, ventilation par taux du pack
pays (une ligne sans règle connue du pack paraît dans un seau « règle
inconnue », jamais fusionnée dans un taux), et **crédit antérieur** lu au
solde du compte de crédit du pack à la veille du mois. Aucune mémoire de
déclaration ne se substitue à ce solde : si le mois précédent s'est terminé
en crédit sans que la liquidation soit comptabilisée, l'écran l'avertit et
propose l'écriture de report **en brouillon** — à relire et à saisir
manuellement dans le Grand livre, rien n'est créé ni comptabilisé
automatiquement. Tant que ce brouillon n'est pas comptabilisé, le crédit ne
se reporte pas.

Le **registre** liste chaque opération TVA du mois (date, tiers, référence
de facture, base HT quand elle est reprise des lignes principales, taux,
TVA, sens, compte, état vérifié), filtrable par sens et par recherche. Les
pièces encore en attente de validation sont exclues du calcul mais
**nommées** dans les contrôles, avec un lien vers l'écran concerné. Un
dossier déclaré non assujetti affiche un bandeau explicite et les mêmes
chiffres, jamais un écran vide ; un mois sans TVA affiche une déclaration
à zéro explicite.

Tant que le mois est ouvert, la déclaration est **provisoire**. Une fois le
mois clôturé dans **Clôture**, elle devient **arrêtée** — la déclaration ne
clôture jamais le mois elle-même. Le dépôt reste **manuel** sur le portail
de l'administration (OTR au Togo) : l'application ne transmet rien. Après
le dépôt, enregistrez-le dans l'écran TVA (date, référence, note ; droit
**Validation**) : les totaux tels que déposés sont conservés avec l'acteur.
Un second dépôt actif est refusé ; pour corriger, un utilisateur
**Réglages** révoque d'abord le dépôt avec un motif, puis un nouveau dépôt
peut être enregistré. Si le mois est ensuite rouvert et corrigé, l'écran
signale l'**écart** entre les totaux déposés et les totaux recalculés,
champ par champ, avec la date du dépôt.

La déclaration s'exporte en CSV, le registre aussi — mêmes chiffres que
l'écran — et la page imprimable reprend totaux et ventilation par taux.
Hors périmètre : télédéclaration, format officiel du portail, crédit
remboursable (report seulement) et déclaration annuelle.

## Immobilisations : registre, dotation et cession

L'écran **Immobilisations** tient le registre du parc, **déclaré par le
cabinet** : chaque immobilisation est saisie unitairement (libellé,
catégorie libre, compte d'immobilisation 2xx et compte d'amortissement
28x choisis au plan comptable, date de mise en service, valeur brute,
valeur résiduelle éventuelle, durée en mois, justificatif du dossier si
vous en avez un). Rien n'est déduit d'une pièce : une facture d'achat
reste un document ordinaire de la file HITL et ne crée jamais
d'immobilisation toute seule — c'est vous qui décidez qu'un achat entre
au registre, et à quelle date il entre en service.

L'amortissement est **linéaire**, sur la durée que vous déclarez pour
chaque immobilisation : aucune durée par catégorie, aucun taux imposé.
La base amortissable est la valeur brute moins la valeur résiduelle.
Le premier et le dernier mois sont calculés **au prorata des jours en
service** dans le mois — jour de mise en service inclus, jour de
cession exclu — arrondis au franc le plus proche, le dernier mois
absorbant le reste pour que le cumul égale exactement la base, au
franc près, sans jamais la dépasser. Cette convention de prorata est
un choix d'implémentation : **elle reste à valider avec votre
expert-comptable avant un pilote sur dossier réel**, comme les durées
elles-mêmes. La fiche de chaque immobilisation montre l'échéancier
complet, mois par mois (jours en service, dotation, cumul, valeur
nette comptable), avant toute comptabilisation.

La dotation du mois se fait en **trois gestes**, jamais
automatiquement : l'**aperçu** du mois, qui n'écrit rien et liste
aussi les immobilisations exclues avec leur motif (pas encore en
service, cédée, entièrement amortie) ; la **génération du brouillon**,
une seule écriture sur le journal OD datée du dernier jour du mois —
débit 681 du total, un crédit par compte 28x concerné, le détail par
immobilisation conservé et relu tel quel ; puis la
**comptabilisation**, explicite. Un seul jeu de dotations par mois et
par dossier : un second geste est refusé en nommant l'écriture
existante. Pour corriger, extournez l'écriture dans le Grand livre,
puis régénérez : l'originale, l'extourne et le nouveau jeu restent
lisibles. Les verrous s'appliquent aux deux gestes d'écriture : mois
clôturé dans **Clôture** ou date hors de l'exercice ouvert, la
génération comme la comptabilisation sont refusées, mois ou exercice
nommé.

La **cession** se déclare de la même façon : date, prix (0 pour une
mise au rebut) et compte de règlement de classe 4 ou 5 que vous
choisissez. Avant le geste, l'écran montre la valeur nette comptable
à la date — prorata jusqu'à la veille — et le résultat de cession. Le
brouillon OD, daté du jour de cession, sort l'immobilisation du
bilan : débit 812 de la valeur nette, débit 28x du cumul, crédit 2xx
de la valeur brute, débit du compte de règlement et crédit 822 du
prix, exactement équilibré, sans ligne à zéro (trois lignes pour une
mise au rebut amortie, deux si elle est entièrement amortie). Le
statut « Cédée » n'est posé qu'à la comptabilisation ; une cession
extournée rend l'immobilisation au parc. Après la cession, plus
aucune dotation n'est générée pour elle — le mois de cession garde
son prorata. **La TVA sur cession n'est pas traitée** : si elle
s'applique à votre dossier, elle se saisit hors de cet écran.

Le registre se contrôle contre le grand livre : pour chaque compte
d'immobilisation, la somme des valeurs brutes du parc en service est
comparée au solde comptabilisé du compte. Un écart est un
**avertissement nommé par compte, jamais un blocage** — il signale par
exemple une reprise d'à-nouveaux sans registre détaillé, ou une
acquisition comptabilisée non encore déclarée ; à vous d'arbitrer.
Les à-nouveaux portent les soldes, le registre porte le parc, et
l'application ne les réconcilie pas à votre place. Le registre
s'exporte en CSV, mêmes chiffres que l'écran.

Une fiche sans dotation se corrige ou se supprime librement. Dès
qu'une dotation est comptabilisée — ou qu'un brouillon vivant fige
les montants — les champs chiffrés (valeurs, durée, mise en service,
comptes) sont refusés en nommant les écritures : la correction passe
alors par une cession et une nouvelle fiche, jamais par une
réécriture de l'historique. Libellé et catégorie restent modifiables.
Chaque déclaration, génération, comptabilisation et cession est
auditée (acteur, montants, écriture).

Hors périmètre : amortissement dégressif, amortissement HAO (852),
amortissements dérogatoires, provisions et dépréciations 29x,
réévaluations, import CSV du registre, création depuis une facture
HITL, TVA et facture de cession, plus-value fiscale, cession
partielle, échange ou apport, rattrapage des dotations des exercices
antérieurs.

## 8. Justifier : la piste d'audit

Chaque action significative est consignée dans un **journal d'audit** :
approbation, correction, rejet, extourne, répartition, séparation de frais,
changement de seuil, rotation de jeton, échecs d'authentification,
verrouillages. Chaque entrée dit **qui** a agi, **quand**, sur **quoi**, et
avec quel détail.

Après la résolution d'une tâche HITL, l'écran vous montre l'entrée d'audit
enregistrée. C'est votre réponse à la question que tout réviseur posera :
« qui a validé cette écriture, et sur la base de quoi ? » La pièce d'origine
reste consultable, servie depuis le stockage du dossier, avec vérification de
son empreinte à la lecture : si le fichier stocké ne correspond plus à
l'empreinte calculée à la réception, il n'est pas servi comme si de rien
n'était.

## 9. Vos craintes, et nos réponses

### « Et si l'IA se trompe de compte ? »

Elle se trompera, parfois. La question est de savoir où l'erreur s'arrête.
Trois mécanismes la contiennent : l'IA ne choisit jamais librement un numéro
de compte — elle sélectionne parmi cinq candidats issus du plan SYSCOHADA et
de l'historique du fournisseur ; en dessous de votre seuil de confiance,
l'écriture attend votre décision ; et les suggestions sont visuellement
distinctes des écritures confirmées, avec leur niveau de confiance affiché.
Une erreur qui passerait malgré tout se corrige par extourne, avec trace.

### « Et si la lecture de la facture est fausse ? »

Un montant mal lu est le risque le plus concret. Les défenses : les champs
peu confiants sont signalés en ambre, les totaux incohérents (HT + TVA ≠ TTC)
sont détectés, et le document reste affiché à côté des valeurs pour votre
comparaison. La limite, déjà dite : pas encore de surlignage sur l'image de
l'endroit où la valeur a été lue. Sur les pièces à enjeu, relisez le document,
pas seulement les champs.

### « Les règles fiscales sont-elles fiables ? »

C'est le point de vigilance majeur, et nous serons francs : **une partie des
règles fiscales n'est pas encore vérifiée** sur les sources officielles (DGI
pour la Côte d'Ivoire, OTR pour le Togo). Le dossier de validation fiscale
(`docs/fiscal-validation.md`) liste chaque point en attente de confirmation :
conséquence exacte de l'absence de FNE sur la déduction de TVA, liste complète
des produits au taux réduit, calendrier et mentions de la facture électronique
certifiée togolaise, base de calcul de certaines retenues, et ainsi de suite.

Le comportement de l'application face à cette incertitude est le suivant :
les règles vivent dans des fichiers versionnés, datés et sourcés — jamais
codées en dur en silence ; une règle non vérifiée est **signalée dans
l'écran** et son application **envoie l'écriture en validation humaine**. Vous
tranchez, en connaissance de cause. Mais comprenez bien ce que cela signifie :
sur ces points, l'application vous alerte, elle ne vous couvre pas. La
validation des règles par un expert et par l'administration reste un chantier
ouvert, et votre revue du dossier de validation fiscale y a toute sa place.

### « Mes données clients sont-elles en sécurité ? »

Chaque dossier est isolé : un jeton ne donne accès qu'à son dossier, et les
tentatives d'accès croisé sont refusées. Les jetons sont stockés hachés, avec
limitation de débit et verrouillage temporaire après des échecs répétés
d'authentification ; la rotation d'un jeton révoque immédiatement les anciens.
Les pièces sont stockées par dossier et relues avec vérification d'empreinte.
Quand le frontend et l'API sont servis sur deux adresses différentes, seules
les origines explicitement autorisées peuvent appeler l'API depuis un
navigateur.

Ce que nous ne prétendons pas : l'application ne remplace ni votre politique
de sauvegarde, ni la gestion des accès dans votre cabinet. Qui détient un
jeton de validation peut valider. Distribuez les droits comme vous
distribueriez des clés.

### « Que se passe-t-il si je rejette une tâche ? »

Rien n'est comptabilisé, et la décision est tracée. Le rejet écarte la
proposition ; il ne supprime ni la pièce ni l'historique. Si la pièce doit
finalement être comptabilisée, elle peut être retraitée ou saisie
manuellement dans le journal.

### « Puis-je faire confiance aux montants ? »

Les montants sont des **entiers en francs CFA**, du premier calcul au dernier
affichage. Pas de décimales, pas de virgule flottante, pas d'arrondi
silencieux. Une répartition doit sommer exactement au montant importé, une
écriture doit équilibrer exactement, et les dépassements de capacité sont
détectés plutôt que tronqués. Quand un total ne tombe pas juste, l'application
refuse et vous dit de combien — elle ne « force » jamais l'équilibre.

### « Qu'est-ce que l'application ne fait pas encore ? »

Pour éviter toute mauvaise surprise, voici les limites connues à ce jour :

- La comptabilisation automatique d'une facture depuis son envoi est différée
  (voir §2) : extraction oui, écriture proposée en production, pas encore.
- Pas d'ingestion directe WhatsApp ou e-mail : la pièce entre par Upload.
- Pas de surlignage des valeurs lues sur l'image du document (relecture en
  valeurs seules).
- Pas d'assistant conversationnel dans l'application.
- Une partie des règles fiscales reste à vérifier (voir ci-dessus).
- Deux pays (CI, TG) et une devise (XOF) : pas de multi-devises, pas encore
  d'autres pays UEMOA.

## 10. Questions fréquentes

**Puis-je modifier une écriture comptabilisée ?**
Non. Ni modifier, ni supprimer. Vous l'extournez, puis vous saisissez
l'écriture correcte. L'originale, l'extourne et le remplacement restent
lisibles et reliés.

**Que se passe-t-il si j'envoie deux fois la même facture ?**
Le second envoi est refusé : même empreinte de fichier, même dossier, pas de
doublon. Si le fichier a été rescanné — donc différent — il sera traité comme
une nouvelle pièce ; votre relecture reste le dernier rempart.

**Comment sont traités les frais Wave, Orange Money, MTN MoMo ?**
Séparément du principal, toujours. Le principal relève des comptes 55x, les
frais du compte 6317. Dans le rapprochement, vous saisissez les frais dans
leur champ dédié ; principal + frais doit égaler le montant importé, et la
ligne du relevé n'est jamais réécrite.

**Je n'ai pas encore l'écriture correspondante. Puis-je quand même séparer
les frais ?**
Oui. Séparez les frais seuls ; le principal reste à rapprocher plus tard, et
le rapprochement visera alors le principal net des frais déjà séparés.

**J'ai cliqué deux fois. Ai-je créé deux lignes de frais ?**
Non. La deuxième soumission est refusée ; une seule ligne de frais existe par
opération, garantie par la base de données.

**Une ligne de relevé n'a aucune suggestion. Suis-je bloqué ?**
Non. Le formulaire de répartition s'ouvre quand même : vous ajoutez les
écritures comptabilisées à la main, ou vous séparez les frais seuls.

**Que faire si une écriture ne s'équilibre pas ?**
La corriger : l'application refuse l'enregistrement et indique l'écart. Elle
ne crée jamais de ligne d'équilibrage automatique à votre insu.

**Puis-je voir qui a validé quoi ?**
Oui. Chaque décision est dans le journal d'audit — acteur, heure, action,
détail — et l'entrée correspondante s'affiche après la résolution d'une
tâche.

**Quels pays et quelles devises ?**
Côte d'Ivoire et Togo, en francs CFA (XOF) uniquement, montants entiers sans
décimales.

**Une règle fiscale marquée « non vérifiée », je fais quoi ?**
Vous tranchez en connaissance de cause : l'écriture vous est soumise en
validation au lieu d'être appliquée en silence. Si le point engage la
déclaration, référez-vous au dossier de validation fiscale et, au besoin, à
l'administration. Votre décision est tracée.

**Qui est responsable en cas d'erreur comptabilisée ?**
Vous, comme avec tout outil de production comptable. L'application est conçue
pour que les erreurs remontent jusqu'à vous plutôt que de passer en silence —
seuils, alertes, piste d'audit — mais la validation finale vous appartient.

## Un cabinet, plusieurs dossiers

Une même identité peut suivre plusieurs dossiers clients sans se
déconnecter : le sélecteur en en-tête affiche le dossier actif
(nom et pays) et la liste de vos adhésions. Basculer purge
l'écran et recharge sur le nouveau dossier ; aucune donnée du
dossier précédent — listes, compteurs, aperçus — ne reste
affichée. Chaque dossier garde ses propres droits : lecture
seule ici, validation HITL là, réglages ailleurs, selon
l'adhésion que le propriétaire du dossier vous a attribuée.

L'écran « Dossiers » liste vos adhésions et vos rôles. Un
propriétaire y ajoute un collègue déjà préautorisé (retrouvé par
son courriel, lié par son identité), règle ses droits ou le
retire ; le dernier propriétaire d'un dossier ne peut pas être
retiré. Si votre adhésion au dossier ouvert est retirée pendant
que vous travaillez, l'écran vous le dit et vous ramène au
sélecteur : jamais de bascule silencieuse vers un autre client.

Créer un dossier depuis l'écran exige un droit dédié d'opérateur
cabinet, attribué par l'opérateur : l'identifiant est généré par
le serveur, les journaux sont semés, vous devenez propriétaire.
Un dossier créé ainsi n'a aucun compte financier : pas de
rapprochement bancaire tant que l'écran correspondant n'existe
pas. Un dossier ne se supprime ni ne s'archive depuis l'écran.
Aucune auto-inscription ni invitation par courriel : un nouveau
collègue est d'abord préautorisé par l'opérateur.

## 11. Glossaire

- **HITL** (*human in the loop*) : validation humaine. La file des pièces qui
  attendent votre décision.
- **Imputation** : le choix des comptes sur lesquels une pièce est
  comptabilisée.
- **Extourne** : écriture inverse qui annule comptablement une écriture
  postée, sans la modifier.
- **Rapprochement** : mise en correspondance d'une ligne de relevé (bancaire
  ou Mobile Money) avec une ou plusieurs écritures comptabilisées.
- **Répartition (split)** : ventilation du montant d'une ligne de relevé entre
  plusieurs écritures, et éventuellement des frais d'opérateur, sans modifier
  la ligne importée.
- **Principal net** : montant de la ligne de relevé diminué des frais déjà
  séparés ; c'est lui qu'il reste à rapprocher.
- **Tenant** : un dossier client, isolé des autres dossiers.
- **FNE / RNE** : facture / reçu normalisé électronique (Côte d'Ivoire).
- **FEC** : facture électronique certifiée (Togo).
- **Points de base (bp)** : centièmes de pour cent. 8 500 bp = 85 %.

---

*Ce guide décrit l'application telle qu'elle fonctionne aujourd'hui. Les
limites signalées — imputation automatique différée, règles fiscales en cours
de vérification — font partie du produit actuel : elles sont écrites ici pour
que vous puissiez organiser votre contrôle en conséquence.*
