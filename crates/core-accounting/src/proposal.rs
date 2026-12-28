//! Proposition d'écriture équilibrée pour une facture fournisseur XOF (#91).
//!
//! Le modèle (Gemini Decisions) suggère uniquement les comptes d'achat, un
//! par ligne extraite. Les montants viennent de l'extraction, jamais du
//! modèle : ce module les revalide de façon déterministe (arithmétique
//! i64 vérifiée, TVA recalculée depuis les règles fiscales versionnées)
//! et construit les lignes d'achat, de TVA récupérable si applicable et
//! la contrepartie fournisseur (401). Si le compte, la TVA ou les totaux
//! ne peuvent pas être validés, le résultat est un refus motivé et aucune
//! écriture n'est créée : la proposition n'est pas une écriture, elle ne
//! touche pas le grand livre (l'envoi en validation humaine est #92).

use crate::country_pack::{VatAccountMappingBook, VatMappingRole};
use crate::model::{AccountCatalog, AccountCode, CountryCode, LineRole, Side, Xof};
use crate::tax::{TaxRuleBook, TaxRuleKind};
use crate::withholding::{
    decide_tg_withholding, WithholdingDecision, WithholdingFacts, WithholdingMotive,
    WithholdingOutcome,
};
use serde::Serialize;

/// Compte fournisseur, contrepartie créditrice d'une facture d'achat.
pub const SUPPLIER_ACCOUNT: &str = "401";
/// TVA récupérable sur achats (charges et stocks), flux sans livre
/// de mappings TVA (packs v1 courants, historique figé) : le
/// comportement d'avant la ventilation par nature est conservé tel
/// quel. Dès que le pack résolu déclare un livre de mappings, le
/// compte vient des données du pack via son rôle (#111), jamais
/// d'ici.
pub const VAT_INPUT_ACCOUNT: &str = "4452";
/// TVA récupérable sur immobilisations (comptes de classe 2), même
/// flux sans livre de mappings que [`VAT_INPUT_ACCOUNT`].
pub const VAT_INPUT_FIXED_ASSET_ACCOUNT: &str = "4451";

/// Rôle de TVA récupérable selon la nature du compte d'achat
/// suggéré (#111, distinction stricte validée pour TG) :
/// immobilisations (classe 2), transport facturé séparément
/// (charges 61), services extérieurs et autres charges (62/63),
/// autres achats sinon. Le rôle ne code aucun numéro de compte :
/// le compte associé est une donnée du pack.
fn vat_recoverable_role(purchase_account: &str) -> VatMappingRole {
    let code = purchase_account;
    if code.starts_with('2') {
        VatMappingRole::VatRecoverableFixedAssets
    } else if code.starts_with("61") {
        VatMappingRole::VatRecoverableOther1
    } else if code.starts_with("62") || code.starts_with("63") {
        VatMappingRole::VatRecoverableOther2
    } else {
        VatMappingRole::VatRecoverablePurchases
    }
}

/// Une ligne de facture telle qu'extraite de la pièce (montants XOF entiers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedPurchaseLine {
    pub line_ref: String,
    pub description: String,
    pub amount_ht: Option<i64>,
    /// Taux de TVA imprimé sur la pièce, converti en points de base
    /// (18 % = 1800). Information lue sur la pièce, pas une décision :
    /// il doit correspondre à une règle fiscale vérifiée pour être retenu.
    pub vat_rate_printed_bp: Option<u32>,
    pub vat_amount: Option<i64>,
    /// Taux AIRSI réduit imprimé sur la pièce (bp), lu tel quel :
    /// reconnu pour information dans le seul flux achats quand le
    /// pack résolu est ci-2026-v2-1 2.1.0 (pas de retenue côté
    /// acheteur, validation expert 24/12). Aucun calcul, aucun
    /// taux déduit d'une catégorie de produit (liste DGI absente).
    pub airsi_rate_printed_bp: Option<u32>,
    /// Taux AIRSI présent sur la pièce mais illisible (v2 :
    /// `null` + statut UNREADABLE) : refus motivé, jamais un
    /// saut silencieux comme l'absence du champ.
    pub airsi_rate_unreadable: bool,
    /// Valeur AIRSI présente mais non convertible en points de
    /// base entiers (v1 : pourcentage numérique hors conversion
    /// exacte) : non prise en charge, refus motivé — jamais
    /// confondue avec l'absence du champ.
    pub airsi_rate_unsupported: bool,
    pub amount_ttc: Option<i64>,
}

/// Compte d'achat suggéré par le modèle pour une ligne. Jamais un montant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestedPurchaseAccount {
    pub line_ref: String,
    pub account_code: Option<String>,
    pub confidence_bp: u16,
    pub candidate_rank: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurchaseProposalInput {
    pub country: CountryCode,
    /// Date d'émission de la facture (YYYY-MM-DD), pour résoudre les
    /// règles fiscales applicables. `None` si illisible.
    pub issue_date: Option<String>,
    pub currency_is_xof: bool,
    /// Drapeaux qualité de l'extraction (flou, tronqué, etc.).
    pub quality_flags: Vec<String>,
    pub supplier_name: Option<String>,
    pub lines: Vec<ExtractedPurchaseLine>,
    pub total_ht: Option<i64>,
    pub total_vat: Option<i64>,
    pub total_ttc: Option<i64>,
    pub suggestions: Vec<SuggestedPurchaseAccount>,
    /// Faits de retenue TG (#192) assemblés par l'appelant
    /// (marquage cabinet du tiers + attestation/dispense/NIF de
    /// l'extraction). `None` hors TG ou tiers non résolu : aucune
    /// retenue, comportement antérieur inchangé (CI/SN compris).
    pub withholding_facts: Option<WithholdingFacts>,
}

/// Motif de refus, affichable tel quel. Aucune écriture n'est créée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProposalRefusalCode {
    CurrencyNotXof,
    QualityFlagsPresent,
    IssueDateMissing,
    IssueDateInvalid,
    PackNotEffectiveOnDate,
    PackProvenanceMismatch,
    NoLines,
    DuplicateLineRef,
    LineAmountMissing,
    LineAmountNotPositive,
    TotalsMissing,
    TotalsInconsistent,
    VatNotValidated,
    AirsiNotValidated,
    AccountSuggestionMissing,
    AccountNotSelected,
    AccountUnknown,
    AccountNotPostable,
    AccountClassNotAllowed,
    Overflow,
}

impl ProposalRefusalCode {
    /// Abstention du modèle (#105, revue Instinct) : aucun compte
    /// sélectionné ou aucune suggestion pour la ligne. C'est un
    /// résultat valide à revoir (l'imputation définit le compte non
    /// sélectionné comme `needs_human_review`), pas un refus métier
    /// dur : aucun dossier BLOCKED, aucune écriture fabriquée, le
    /// document reste lisible avec le motif de refus. Tous les
    /// autres codes sont des refus durs (donnée comptable invalide,
    /// règle fiscale, compte inconnu/non imputable/interdit,
    /// totaux incohérents…) : dossier BLOCKED en tri, jamais
    /// approuvable, correction à la source + rejeu. Le `match` est
    /// exhaustif : un nouveau code doit être classé ici.
    pub fn is_abstention(self) -> bool {
        match self {
            Self::AccountNotSelected | Self::AccountSuggestionMissing => true,
            Self::CurrencyNotXof
            | Self::QualityFlagsPresent
            | Self::IssueDateMissing
            | Self::IssueDateInvalid
            | Self::PackNotEffectiveOnDate
            | Self::PackProvenanceMismatch
            | Self::NoLines
            | Self::DuplicateLineRef
            | Self::LineAmountMissing
            | Self::LineAmountNotPositive
            | Self::TotalsMissing
            | Self::TotalsInconsistent
            | Self::VatNotValidated
            | Self::AirsiNotValidated
            | Self::AccountUnknown
            | Self::AccountNotPostable
            | Self::AccountClassNotAllowed
            | Self::Overflow => false,
        }
    }

    /// Refus métier dur au sens ADR 001 §3 (voir `is_abstention`).
    pub fn is_hard_block(self) -> bool {
        !self.is_abstention()
    }
}

/// Un ensemble de refus est un blocage dur dès qu'un motif dur est
/// présent ; une abstention seule (ou mêlée à aucun motif dur) ne
/// crée pas de dossier BLOCKED.
pub fn refusals_are_hard_block(refusals: &[ProposalRefusal]) -> bool {
    refusals.iter().any(|refusal| refusal.code.is_hard_block())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProposalRefusal {
    pub code: ProposalRefusalCode,
    pub message: String,
    pub line_ref: Option<String>,
}

impl ProposalRefusal {
    /// Refus motivé sans ligne, construit aussi par l'appelant qui
    /// résout le pack pays avant le builder (#110 : datation stricte,
    /// provenance divergente).
    pub fn new(code: ProposalRefusalCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            line_ref: None,
        }
    }

    fn for_line(code: ProposalRefusalCode, message: impl Into<String>, line_ref: &str) -> Self {
        Self {
            code,
            message: message.into(),
            line_ref: Some(line_ref.to_owned()),
        }
    }
}

/// Une ligne de l'écriture proposée. Montant strictement positif, le sens
/// est dans `side`. `confidence_bp` / `candidate_rank` ne sont présents
/// que sur les lignes d'achat suggérées par le modèle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProposedEntryLine {
    pub line_no: u32,
    pub line_ref: Option<String>,
    pub account_code: String,
    pub side: Side,
    pub amount_xof: i64,
    pub role: LineRole,
    pub label: Option<String>,
    pub tax_rule_id: Option<String>,
    pub confidence_bp: Option<u16>,
    pub candidate_rank: Option<u8>,
}

/// Avertissement HITL non bloquant : l'identifiant de règle vit
/// uniquement dans `policy_id`, `detail` porte la phrase exacte
/// affichée à l'humain, sans suffixe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HitlWarning {
    pub policy_id: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PurchaseEntryProposal {
    pub lines: Vec<ProposedEntryLine>,
    pub total_ht_xof: i64,
    pub total_vat_xof: i64,
    pub total_ttc_xof: i64,
    /// Compatibilité API : toujours 0 sur les propositions
    /// d'achat (pas de retenue AIRSI côté acheteur, validation
    /// expert 24/12 ; contrepartie fournisseur au TTC intégral).
    pub total_airsi_xof: i64,
    /// Notes non bloquantes à porter dans le détail de la tâche
    /// HITL (taux réduit AIRSI visible, pack CI 2.1.0) : la
    /// proposition reste PENDING_HITL, jamais de POSTED sans
    /// action humaine.
    pub hitl_warnings: Vec<HitlWarning>,
    /// Retenue TG appliquée (#192), ligne créditrice au compte du
    /// mapping pack et contrepartie fournisseur nette. `None` si
    /// aucune retenue ; le motif explicite est alors dans
    /// `withholding_motive` quand des faits TG étaient fournis.
    pub withholding: Option<Box<WithholdingDecision>>,
    pub withholding_motive: Option<Box<WithholdingMotive>>,
    pub total_withholding_xof: i64,
    pub total_debit_xof: i64,
    pub total_credit_xof: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalOutcome {
    Proposed(PurchaseEntryProposal),
    Refused(Vec<ProposalRefusal>),
}

/// Construit la proposition, ou les motifs de refus. Fonction pure :
/// aucun accès base, aucune écriture créée dans les deux cas.
pub fn propose_purchase_entry(
    input: &PurchaseProposalInput,
    catalog: &dyn AccountCatalog,
    tax_book: &TaxRuleBook,
) -> ProposalOutcome {
    propose_purchase_entry_with_vat_mappings(input, catalog, tax_book, None)
}

/// Comme [`propose_purchase_entry`], avec le livre de mappings TVA
/// du pack résolu quand il en déclare un (#111) : le compte de TVA
/// récupérable est alors ventilé par nature via les rôles du pack
/// (classe 2, charges 61, charges 62/63, autres achats), compte et
/// libellé lus dans les données du pack. Sans livre (packs v1
/// courants, affichage historique figé), le comportement antérieur
/// est inchangé : 4451 en classe 2, 4452 sinon, aucune ventilation
/// 4453/4454 prétendue. Un rôle absent du livre refuse la ligne
/// plutôt que de retomber sur un compte deviné. La proposition
/// reste soumise à validation humaine et aux blocages existants
/// (mappings non vérifiés notamment) : rien n'est comptabilisé ici.
pub fn propose_purchase_entry_with_vat_mappings(
    input: &PurchaseProposalInput,
    catalog: &dyn AccountCatalog,
    tax_book: &TaxRuleBook,
    vat_mappings: Option<&VatAccountMappingBook>,
) -> ProposalOutcome {
    let mut refusals: Vec<ProposalRefusal> = Vec::new();

    if !input.currency_is_xof {
        refusals.push(ProposalRefusal::new(
            ProposalRefusalCode::CurrencyNotXof,
            "Devise non XOF ou illisible : aucune écriture proposée.",
        ));
    }
    if !input.quality_flags.is_empty() {
        refusals.push(ProposalRefusal::new(
            ProposalRefusalCode::QualityFlagsPresent,
            format!(
                "Qualité d'extraction insuffisante ({}) : montants non validables.",
                input.quality_flags.join(", ")
            ),
        ));
    }
    if input.lines.is_empty() {
        refusals.push(ProposalRefusal::new(
            ProposalRefusalCode::NoLines,
            "Aucune ligne extraite : aucune écriture proposée.",
        ));
    }
    for (index, line) in input.lines.iter().enumerate() {
        if input.lines[..index]
            .iter()
            .any(|previous| previous.line_ref == line.line_ref)
        {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::DuplicateLineRef,
                "Référence de ligne en double dans l'extraction.",
                &line.line_ref,
            ));
        }
    }
    if !refusals.is_empty() {
        return ProposalOutcome::Refused(refusals);
    }

    // --- Comptes d'achat suggérés (le modèle ne propose que des comptes) ---
    // Le montant HT est validé indépendamment de la présence du
    // compte (#105, revue Instinct) : une ligne en abstention
    // (compte non sélectionné / suggestion absente) avec un HT
    // illisible ou non positif porte aussi le refus dur du montant,
    // sinon une autre ligne valide couvrant les totaux imprimés
    // masquerait le blocage et le document resterait EXTRACTED.
    let mut purchase_lines: Vec<ProposedEntryLine> = Vec::new();
    for line in &input.lines {
        let suggestion = input
            .suggestions
            .iter()
            .find(|suggestion| suggestion.line_ref == line.line_ref);
        let mut selected: Option<(&str, u16, Option<u8>)> = None;
        match suggestion {
            None => refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::AccountSuggestionMissing,
                "Aucune suggestion de compte pour cette ligne.",
                &line.line_ref,
            )),
            Some(suggestion) => match suggestion.account_code.as_deref() {
                None => refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::AccountNotSelected,
                    "Le modèle n'a sélectionné aucun compte pour cette ligne.",
                    &line.line_ref,
                )),
                Some(code) => match AccountCode::new(code) {
                    Err(_) => refusals.push(ProposalRefusal::for_line(
                        ProposalRefusalCode::AccountUnknown,
                        format!("Compte suggéré invalide : {code}."),
                        &line.line_ref,
                    )),
                    Ok(account) if !catalog.contains(&account) => {
                        refusals.push(ProposalRefusal::for_line(
                            ProposalRefusalCode::AccountUnknown,
                            format!("Compte suggéré absent du plan comptable : {code}."),
                            &line.line_ref,
                        ))
                    }
                    Ok(account) if !catalog.is_postable(&account) => {
                        refusals.push(ProposalRefusal::for_line(
                            ProposalRefusalCode::AccountNotPostable,
                            format!("Compte suggéré non imputable : {code}."),
                            &line.line_ref,
                        ))
                    }
                    // Même périmètre que la recherche de candidats :
                    // immobilisations, stocks et charges. Jamais la TVA
                    // (445x), le fournisseur (401) ou un compte de produits.
                    Ok(account) if !matches!(account.class(), 2 | 3 | 6) => {
                        refusals.push(ProposalRefusal::for_line(
                            ProposalRefusalCode::AccountClassNotAllowed,
                            format!("Compte suggéré hors classes d'achat (2, 3, 6) : {code}."),
                            &line.line_ref,
                        ))
                    }
                    Ok(_) => {
                        selected =
                            Some((code, suggestion.confidence_bp, suggestion.candidate_rank));
                    }
                },
            },
        }
        // Contrôle du montant HT, compte présent ou non.
        let amount_ht = match line.amount_ht {
            None => {
                refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::LineAmountMissing,
                    "Montant HT illisible pour cette ligne.",
                    &line.line_ref,
                ));
                None
            }
            Some(amount) if amount <= 0 => {
                refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::LineAmountNotPositive,
                    "Montant HT nul ou négatif : avoirs et lignes nulles non proposés.",
                    &line.line_ref,
                ));
                None
            }
            Some(amount) => Some(amount),
        };
        if let (Some((code, confidence_bp, candidate_rank)), Some(amount_ht)) =
            (selected, amount_ht)
        {
            purchase_lines.push(ProposedEntryLine {
                line_no: 0, // renuméroté à la fin
                line_ref: Some(line.line_ref.clone()),
                account_code: code.to_owned(),
                side: Side::Debit,
                amount_xof: amount_ht,
                role: LineRole::Principal,
                label: Some(line.description.clone()),
                tax_rule_id: None,
                confidence_bp: Some(confidence_bp),
                candidate_rank,
            });
        }
    }

    // --- TVA : recalculée depuis les règles vérifiées, jamais reprise
    // telle quelle sans contrôle. ---
    // (compte TVA, règle, libellé) -> montant, ordre d'apparition.
    let mut vat_groups: Vec<(String, String, String, i64)> = Vec::new();
    let mut line_vat_total: i64 = 0;
    for line in &input.lines {
        let Some(amount_ht) = line.amount_ht.filter(|amount| *amount > 0) else {
            continue; // déjà refusé ci-dessus
        };
        let printed_rate = line.vat_rate_printed_bp;
        let printed_amount = line.vat_amount;
        if printed_amount.is_some_and(|amount| amount < 0) {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::VatNotValidated,
                "Montant de TVA négatif sur la ligne.",
                &line.line_ref,
            ));
            continue;
        }
        let vat_applies = printed_rate.is_some_and(|rate| rate > 0)
            || printed_amount.is_some_and(|amount| amount > 0);
        if !vat_applies {
            // Sans TVA : le TTC de ligne, s'il est lisible, doit égaler le HT.
            if line.amount_ttc.is_some_and(|ttc| ttc != amount_ht) {
                refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::TotalsInconsistent,
                    "TTC de ligne différent du HT alors qu'aucune TVA n'est indiquée.",
                    &line.line_ref,
                ));
            }
            continue;
        }
        let Some(rate_bp) = printed_rate.filter(|rate| *rate > 0) else {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::VatNotValidated,
                "Montant de TVA présent sans taux imprimé lisible : TVA non validable.",
                &line.line_ref,
            ));
            continue;
        };
        let Some(issue_date) = input.issue_date.as_deref() else {
            refusals.push(ProposalRefusal::new(
                ProposalRefusalCode::IssueDateMissing,
                "Date d'émission illisible : règle de TVA applicable non déterminable.",
            ));
            break;
        };
        let resolution = match tax_book.resolve(input.country, TaxRuleKind::Vat, issue_date) {
            Ok(resolution) => resolution,
            Err(_) => {
                refusals.push(ProposalRefusal::new(
                    ProposalRefusalCode::IssueDateMissing,
                    "Date d'émission invalide : règle de TVA applicable non déterminable.",
                ));
                break;
            }
        };
        let Some(rule) = resolution
            .rules
            .iter()
            .find(|rule| rule.rate_bp == Some(rate_bp))
        else {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::VatNotValidated,
                format!(
                    "Taux de TVA imprimé ({} bp) sans règle fiscale applicable.",
                    rate_bp
                ),
                &line.line_ref,
            ));
            continue;
        };
        if !rule.verified {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::VatNotValidated,
                format!(
                    "Règle de TVA {} non vérifiée : TVA non validable sans validation.",
                    rule.id
                ),
                &line.line_ref,
            ));
            continue;
        }
        let expected_vat = match rule.calculate_tax(Xof(amount_ht)) {
            Ok(amount) => amount.0,
            Err(_) => {
                refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::VatNotValidated,
                    "Recalcul de la TVA impossible pour cette ligne.",
                    &line.line_ref,
                ));
                continue;
            }
        };
        if let Some(printed) = printed_amount {
            if printed != expected_vat {
                refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::VatNotValidated,
                    format!(
                        "TVA imprimée ({printed}) différente de la TVA recalculée ({expected_vat}) selon {}.",
                        rule.id
                    ),
                    &line.line_ref,
                ));
                continue;
            }
        }
        if let Some(ttc) = line.amount_ttc {
            let expected_ttc = match amount_ht.checked_add(expected_vat) {
                Some(total) => total,
                None => {
                    refusals.push(ProposalRefusal::new(
                        ProposalRefusalCode::Overflow,
                        "Dépassement de capacité i64 sur les montants.",
                    ));
                    continue;
                }
            };
            if ttc != expected_ttc {
                refusals.push(ProposalRefusal::for_line(
                    ProposalRefusalCode::TotalsInconsistent,
                    "TTC de ligne différent de HT + TVA recalculée.",
                    &line.line_ref,
                ));
                continue;
            }
        }
        line_vat_total = match line_vat_total.checked_add(expected_vat) {
            Some(total) => total,
            None => {
                refusals.push(ProposalRefusal::new(
                    ProposalRefusalCode::Overflow,
                    "Dépassement de capacité i64 sur les montants.",
                ));
                continue;
            }
        };
        // Le compte TVA suit la nature de l'achat suggéré. Avec le
        // livre de mappings du pack : rôle par nature (classe 2,
        // 61, 62/63, autres achats), compte et libellé des données
        // du pack. Sans livre : comportement antérieur inchangé
        // (4451 classe 2, 4452 sinon).
        let purchase_account = purchase_lines
            .iter()
            .find(|proposed| proposed.line_ref.as_deref() == Some(line.line_ref.as_str()))
            .map(|proposed| proposed.account_code.clone());
        let (vat_account, vat_label) = match (vat_mappings, purchase_account.as_deref()) {
            (Some(book), Some(code)) => {
                let role = vat_recoverable_role(code);
                match book.find(role) {
                    Some(mapping) => (mapping.account_code.clone(), mapping.label.clone()),
                    None => {
                        refusals.push(ProposalRefusal::for_line(
                            ProposalRefusalCode::VatNotValidated,
                            format!(
                                "Aucun mapping TVA du pack pour le rôle {role:?} : \
                                 TVA non ventilable sans donnée de pack."
                            ),
                            &line.line_ref,
                        ));
                        continue;
                    }
                }
            }
            _ => {
                let account = match purchase_account
                    .as_deref()
                    .and_then(|code| AccountCode::new(code).ok())
                {
                    Some(account) if account.class() == 2 => VAT_INPUT_FIXED_ASSET_ACCOUNT,
                    _ => VAT_INPUT_ACCOUNT,
                };
                (account.to_owned(), "TVA récupérable".to_owned())
            }
        };
        if let Some(group) = vat_groups
            .iter_mut()
            .find(|(account, rule_id, _, _)| account == &vat_account && rule_id == &rule.id)
        {
            match group.3.checked_add(expected_vat) {
                Some(total) => group.3 = total,
                None => refusals.push(ProposalRefusal::new(
                    ProposalRefusalCode::Overflow,
                    "Dépassement de capacité i64 sur les montants.",
                )),
            }
        } else {
            vat_groups.push((vat_account, rule.id.clone(), vat_label, expected_vat));
        }
    }

    // --- AIRSI réduit : taux imprimé par ligne, reconnu pour
    // information dans le seul flux achats (quatrième écrit
    // Diago du 2026-12-24) : pas de retenue côté acheteur au
    // régime réel sur ses achats de biens, quel que soit le
    // statut du fournisseur ; proposition classique, 401 au TTC
    // intégral, aucun calcul, aucune ligne 4478. Reconnaissance
    // bornée aux trois couples règle/taux et au triplet exact du
    // pack CI 2.1.0 : même taux sous v1/v2/historique/Togo, taux
    // non pris en charge ou présent illisible = refus motivé,
    // jamais un saut silencieux. Taux absent = achat normal,
    // sans note.
    let mut hitl_warnings: Vec<HitlWarning> = Vec::new();
    for line in &input.lines {
        if line.airsi_rate_unsupported {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::AirsiNotValidated,
                "Taux AIRSI présent sur la pièce mais non convertible en points de base entiers : valeur non prise en charge.",
                &line.line_ref,
            ));
            continue;
        }
        if line.airsi_rate_unreadable {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::AirsiNotValidated,
                "Taux AIRSI présent sur la pièce mais illisible : aucune proposition sans le taux lu.",
                &line.line_ref,
            ));
            continue;
        }
        let Some(rate_bp) = line.airsi_rate_printed_bp else {
            continue;
        };
        let rule = tax_book.rules.iter().find(|rule| {
            rule.kind == TaxRuleKind::Airsi
                && rule.rate_bp == Some(rate_bp)
                && rule.is_airsi_reduced_rate()
        });
        let Some(rule) = rule else {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::AirsiNotValidated,
                format!(
                    "Taux AIRSI imprimé ({rate_bp} bp) sans règle réduite applicable dans le pack résolu."
                ),
                &line.line_ref,
            ));
            continue;
        };
        if !tax_book.is_airsi_reduced_purchase_recognition(rule) {
            refusals.push(ProposalRefusal::for_line(
                ProposalRefusalCode::AirsiNotValidated,
                format!(
                    "Règle AIRSI {} non vérifiée hors reconnaissance du pack CI 2.1.0 : taux imprimé non pris en charge dans ce pack.",
                    rule.id
                ),
                &line.line_ref,
            ));
            continue;
        }
        let warning = HitlWarning {
            policy_id: rule.id.clone(),
            detail: crate::tax::AIRSI_REDUCED_PURCHASE_NOTE.to_owned(),
        };
        if !hitl_warnings.contains(&warning) {
            hitl_warnings.push(warning);
        }
    }

    // --- Totaux : recalculés par le code, qui fait foi (le drapeau
    // arithmetic_consistent du modèle n'est pas repris). ---
    let (total_ht, total_vat, total_ttc) = match (input.total_ht, input.total_vat, input.total_ttc)
    {
        (Some(ht), Some(vat), Some(ttc)) => (ht, vat, ttc),
        _ => {
            refusals.push(ProposalRefusal::new(
                ProposalRefusalCode::TotalsMissing,
                "Totaux HT, TVA ou TTC illisibles : aucune écriture proposée.",
            ));
            return ProposalOutcome::Refused(refusals);
        }
    };
    // Somme des HT seulement si tous les montants sont lisibles :
    // un HT absent est déjà un refus dur (LineAmountMissing), et la
    // somme partielle des autres lignes ne prouve ni cohérence ni
    // incohérence avec le total imprimé.
    if input.lines.iter().all(|line| line.amount_ht.is_some()) {
        let lines_ht: Option<i64> = input
            .lines
            .iter()
            .filter_map(|line| line.amount_ht)
            .try_fold(0i64, |sum, amount| sum.checked_add(amount));
        match lines_ht {
            Some(sum) if sum == total_ht => {}
            Some(_) => refusals.push(ProposalRefusal::new(
                ProposalRefusalCode::TotalsInconsistent,
                "Somme des lignes HT différente du total HT imprimé.",
            )),
            None => refusals.push(ProposalRefusal::new(
                ProposalRefusalCode::Overflow,
                "Dépassement de capacité i64 sur les montants.",
            )),
        }
    }
    if line_vat_total != total_vat {
        refusals.push(ProposalRefusal::new(
            ProposalRefusalCode::TotalsInconsistent,
            "TVA recalculée différente du total TVA imprimé.",
        ));
    }
    match total_ht.checked_add(total_vat) {
        Some(sum) if sum == total_ttc && total_ttc > 0 => {}
        _ => refusals.push(ProposalRefusal::new(
            ProposalRefusalCode::TotalsInconsistent,
            "Total HT + TVA différent du total TTC imprimé.",
        )),
    }

    // Comptes TVA et fournisseur : présents et imputables dans le catalogue.
    for (account, _, _, _) in &vat_groups {
        check_counterpart_account(catalog, account, "TVA récupérable", &mut refusals);
    }
    check_counterpart_account(catalog, SUPPLIER_ACCOUNT, "fournisseur", &mut refusals);

    if !refusals.is_empty() {
        return ProposalOutcome::Refused(refusals);
    }

    // --- Assemblage équilibré : achats HT + TVA = fournisseur TTC. ---
    let mut lines = purchase_lines;
    for (account, rule_id, label, amount) in vat_groups {
        if amount == 0 {
            continue;
        }
        lines.push(ProposedEntryLine {
            line_no: 0,
            line_ref: None,
            account_code: account,
            side: Side::Debit,
            amount_xof: amount,
            role: LineRole::VatInput,
            label: Some(label),
            tax_rule_id: Some(rule_id),
            confidence_bp: None,
            candidate_rank: None,
        });
    }
    // --- Retenue TG art. 98/99 (#192) : assiette brute HT des
    // lignes de prestations (charges 61/62/63 suggérées), taux et
    // compte du pack résolu, jamais en dur. Contrepartie
    // fournisseur au net (TTC - retenue), équilibre exact ; la
    // proposition reste PENDING_HITL (ADR-001). Hors TG ou sans
    // faits, aucun changement (CI/SN inchangés).
    let (withholding, withholding_motive) = match (&input.withholding_facts, input.country) {
        (Some(facts), CountryCode::Tg) => {
            let base: i64 = lines
                .iter()
                .filter(|line| line.role == LineRole::Principal)
                .filter(|line| {
                    line.account_code.starts_with("61")
                        || line.account_code.starts_with("62")
                        || line.account_code.starts_with("63")
                })
                .map(|line| line.amount_xof)
                .sum();
            let document_date = input.issue_date.as_deref().unwrap_or_default();
            match decide_tg_withholding(facts, base, document_date, tax_book, vat_mappings) {
                WithholdingOutcome::Applied(decision) => {
                    let motive = decision.motive.clone();
                    (Some(decision), Some(Box::new(motive)))
                }
                WithholdingOutcome::None(motive) => {
                    // Motif explicite visible en revue : inconnu,
                    // dispense, pack sans mapping… jamais silencieux
                    // quand le cabinet/extraction a fourni des faits.
                    hitl_warnings.push(HitlWarning {
                        policy_id: format!("TG_WITHHOLDING_{}", motive.code),
                        detail: motive.message.clone(),
                    });
                    (None, Some(Box::new(motive)))
                }
            }
        }
        _ => (None, None),
    };
    let withholding_amount = withholding
        .as_ref()
        .map(|decision| decision.amount_xof)
        .unwrap_or(0);
    if withholding_amount >= total_ttc && withholding_amount > 0 {
        return ProposalOutcome::Refused(vec![ProposalRefusal::new(
            ProposalRefusalCode::TotalsInconsistent,
            "Retenue supérieure ou égale au TTC : contrepartie fournisseur nette impossible, aucune écriture proposée.",
        )]);
    }
    if let Some(decision) = &withholding {
        let mut account_refusals = Vec::new();
        check_counterpart_account(
            catalog,
            &decision.account_code,
            "retenue à la source",
            &mut account_refusals,
        );
        if !account_refusals.is_empty() {
            return ProposalOutcome::Refused(account_refusals);
        }
        lines.push(ProposedEntryLine {
            line_no: 0,
            line_ref: None,
            account_code: decision.account_code.clone(),
            side: Side::Credit,
            amount_xof: decision.amount_xof,
            role: LineRole::Withholding,
            label: Some(decision.account_label.clone()),
            tax_rule_id: Some(decision.rule_id.clone()),
            confidence_bp: None,
            candidate_rank: None,
        });
    }
    lines.push(ProposedEntryLine {
        line_no: 0,
        line_ref: None,
        account_code: SUPPLIER_ACCOUNT.to_owned(),
        side: Side::Credit,
        amount_xof: total_ttc - withholding_amount,
        role: LineRole::ThirdParty,
        label: input.supplier_name.clone(),
        tax_rule_id: None,
        confidence_bp: None,
        candidate_rank: None,
    });
    for (index, line) in lines.iter_mut().enumerate() {
        line.line_no = (index + 1) as u32;
    }
    let total_debit: i64 = lines
        .iter()
        .filter(|line| line.side == Side::Debit)
        .map(|line| line.amount_xof)
        .sum();
    debug_assert_eq!(total_debit, total_ttc);
    ProposalOutcome::Proposed(PurchaseEntryProposal {
        lines,
        total_ht_xof: total_ht,
        total_vat_xof: total_vat,
        total_ttc_xof: total_ttc,
        total_airsi_xof: 0,
        hitl_warnings,
        withholding,
        withholding_motive,
        total_withholding_xof: withholding_amount,
        total_debit_xof: total_debit,
        total_credit_xof: total_ttc,
    })
}

fn check_counterpart_account(
    catalog: &dyn AccountCatalog,
    code: &str,
    label: &str,
    refusals: &mut Vec<ProposalRefusal>,
) {
    let Ok(account) = AccountCode::new(code) else {
        return;
    };
    if !catalog.contains(&account) || !catalog.is_postable(&account) {
        refusals.push(ProposalRefusal::new(
            ProposalRefusalCode::AccountNotPostable,
            format!("Compte {label} {code} absent ou non imputable dans le catalogue."),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::JsonAccountCatalog;

    fn catalog() -> JsonAccountCatalog {
        JsonAccountCatalog::from_json(include_str!("../../../specs/syscohada_accounts.json"))
            .expect("repository catalog")
    }

    fn line(
        line_ref: &str,
        amount_ht: Option<i64>,
        rate_bp: Option<u32>,
        vat: Option<i64>,
        ttc: Option<i64>,
    ) -> ExtractedPurchaseLine {
        ExtractedPurchaseLine {
            line_ref: line_ref.to_owned(),
            description: format!("Achat {line_ref}"),
            amount_ht,
            vat_rate_printed_bp: rate_bp,
            vat_amount: vat,
            airsi_rate_printed_bp: None,
            airsi_rate_unreadable: false,
            airsi_rate_unsupported: false,
            amount_ttc: ttc,
        }
    }

    fn suggestion(line_ref: &str, account: Option<&str>) -> SuggestedPurchaseAccount {
        SuggestedPurchaseAccount {
            line_ref: line_ref.to_owned(),
            account_code: account.map(str::to_owned),
            confidence_bp: 9_500,
            candidate_rank: Some(1),
        }
    }

    fn input(
        lines: Vec<ExtractedPurchaseLine>,
        suggestions: Vec<SuggestedPurchaseAccount>,
        totals: (Option<i64>, Option<i64>, Option<i64>),
    ) -> PurchaseProposalInput {
        PurchaseProposalInput {
            country: CountryCode::Ci,
            issue_date: Some("2026-01-05".to_owned()),
            currency_is_xof: true,
            quality_flags: Vec::new(),
            supplier_name: Some("Fournisseur Test".to_owned()),
            lines,
            total_ht: totals.0,
            total_vat: totals.1,
            total_ttc: totals.2,
            suggestions,
            withholding_facts: None,
        }
    }

    fn propose(input: &PurchaseProposalInput) -> ProposalOutcome {
        let book = TaxRuleBook::for_country(input.country).expect("tax book");
        propose_purchase_entry(input, &catalog(), &book)
    }

    fn refusal_codes(outcome: &ProposalOutcome) -> Vec<ProposalRefusalCode> {
        match outcome {
            ProposalOutcome::Refused(refusals) => {
                refusals.iter().map(|refusal| refusal.code).collect()
            }
            ProposalOutcome::Proposed(_) => Vec::new(),
        }
    }

    #[test]
    fn with_vat_builds_balanced_purchase_vat_supplier_lines() {
        let outcome = propose(&input(
            vec![
                line("L1", Some(100_000), Some(1800), Some(18_000), Some(118_000)),
                line("L2", Some(50_000), Some(1800), Some(9_000), Some(59_000)),
            ],
            vec![
                suggestion("L1", Some("604")),
                suggestion("L2", Some("6051")),
            ],
            (Some(150_000), Some(27_000), Some(177_000)),
        ));
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("expected proposal, got {outcome:?}");
        };
        assert_eq!(proposal.lines.len(), 4);
        assert_eq!(proposal.lines[0].account_code, "604");
        assert_eq!(proposal.lines[0].amount_xof, 100_000);
        assert_eq!(proposal.lines[0].confidence_bp, Some(9_500));
        assert_eq!(proposal.lines[2].account_code, VAT_INPUT_ACCOUNT);
        assert_eq!(proposal.lines[2].amount_xof, 27_000);
        assert_eq!(proposal.lines[2].role, LineRole::VatInput);
        assert_eq!(
            proposal.lines[2].tax_rule_id.as_deref(),
            Some("CI_VAT_STANDARD")
        );
        assert_eq!(proposal.lines[3].account_code, SUPPLIER_ACCOUNT);
        assert_eq!(proposal.lines[3].side, Side::Credit);
        assert_eq!(proposal.lines[3].amount_xof, 177_000);
        assert_eq!(proposal.total_debit_xof, proposal.total_credit_xof);
    }

    #[test]
    fn without_vat_has_no_vat_line() {
        let outcome = propose(&input(
            vec![line("L1", Some(80_000), None, None, Some(80_000))],
            vec![suggestion("L1", Some("622"))],
            (Some(80_000), Some(0), Some(80_000)),
        ));
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("expected proposal, got {outcome:?}");
        };
        assert_eq!(proposal.lines.len(), 2);
        assert!(proposal
            .lines
            .iter()
            .all(|line| line.role != LineRole::VatInput));
        assert_eq!(proposal.total_vat_xof, 0);
        assert_eq!(proposal.total_debit_xof, 80_000);
        assert_eq!(proposal.total_credit_xof, 80_000);
    }

    #[test]
    fn mixed_taxed_and_exempt_lines() {
        let outcome = propose(&input(
            vec![
                line("L1", Some(100_000), Some(1800), Some(18_000), Some(118_000)),
                line("L2", Some(20_000), Some(0), Some(0), Some(20_000)),
            ],
            vec![suggestion("L1", Some("604")), suggestion("L2", Some("622"))],
            (Some(120_000), Some(18_000), Some(138_000)),
        ));
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("expected proposal, got {outcome:?}");
        };
        assert_eq!(proposal.lines.len(), 4);
        assert_eq!(proposal.total_debit_xof, 138_000);
    }

    #[test]
    fn fixed_asset_purchase_uses_4451() {
        // Compte de classe 2 postable du catalogue.
        let catalog = catalog();
        let fixed = catalog
            .accounts()
            .iter()
            .find(|account| account.class == 2 && account.is_postable)
            .expect("class 2 postable account")
            .code
            .as_str()
            .to_owned();
        let outcome = propose(&input(
            vec![line(
                "L1",
                Some(100_000),
                Some(1800),
                Some(18_000),
                Some(118_000),
            )],
            vec![suggestion("L1", Some(&fixed))],
            (Some(100_000), Some(18_000), Some(118_000)),
        ));
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("expected proposal, got {outcome:?}");
        };
        assert_eq!(
            proposal.lines[1].account_code,
            VAT_INPUT_FIXED_ASSET_ACCOUNT
        );
    }

    /// Livre de mappings réel du pack brouillon `tg-2026-v2`
    /// (données du dépôt, jamais le flux courant par défaut).
    fn tg_v2_vat_mappings() -> VatAccountMappingBook {
        VatAccountMappingBook::from_yaml(include_str!(
            "../../../country-packs/tg/tg-2026-v2/vat_account_mappings.yaml"
        ))
        .expect("tg-2026-v2 vat mappings")
    }

    fn propose_tg_with_mappings(
        input: &PurchaseProposalInput,
        mappings: Option<&VatAccountMappingBook>,
    ) -> ProposalOutcome {
        let book = TaxRuleBook::for_country(CountryCode::Tg).expect("tg tax book");
        propose_purchase_entry_with_vat_mappings(input, &catalog(), &book, mappings)
    }

    fn tg_v2_2_mappings() -> VatAccountMappingBook {
        VatAccountMappingBook::from_yaml(include_str!(
            "../../../country-packs/tg/tg-2026-v2-2/vat_account_mappings.yaml"
        ))
        .expect("tg-2026-v2-2 mappings")
    }

    fn withholding_facts() -> crate::withholding::WithholdingFacts {
        crate::withholding::WithholdingFacts {
            third_party_id: Some("tp-fictif".to_owned()),
            supplier_name: Some("Prestataire Fictif".to_owned()),
            subject: Some(true),
            is_resident: Some(true),
            attestation: crate::withholding::AttestationFact::PresentValidDate,
            attestation_reference: Some("ATT-FICTIVE".to_owned()),
            attestation_expiry: Some("2026-12-31".to_owned()),
            attestation_confidence_bp: Some(9_500),
            has_nif: true,
            exemption_valid: false,
            exemption_reference: None,
            match_ambiguous: false,
        }
    }

    /// #192 : retenue sur le brut HT des prestations, 401 au net,
    /// ligne 447 rôle Withholding, équilibre exact au XOF.
    #[test]
    fn tg_withholding_balanced_supplier_net() {
        let mut input = tg_input("622");
        input.issue_date = Some("2026-06-15".to_owned());
        input.withholding_facts = Some(withholding_facts());
        let ProposalOutcome::Proposed(proposal) =
            propose_tg_with_mappings(&input, Some(&tg_v2_2_mappings()))
        else {
            panic!("expected proposal");
        };
        let withholding = proposal.withholding.expect("withholding applied");
        assert_eq!(withholding.base_xof, 100_000);
        assert_eq!(withholding.amount_xof, 3_000);
        assert_eq!(proposal.total_withholding_xof, 3_000);
        let line_447 = proposal
            .lines
            .iter()
            .find(|line| line.role == LineRole::Withholding)
            .expect("withholding line");
        assert_eq!(line_447.account_code, "447");
        assert_eq!(line_447.side, Side::Credit);
        assert_eq!(line_447.amount_xof, 3_000);
        assert_eq!(
            line_447.tax_rule_id.as_deref(),
            Some("TG_WITHHOLDING_ART99_3")
        );
        let supplier = proposal
            .lines
            .iter()
            .find(|line| line.account_code == SUPPLIER_ACCOUNT)
            .expect("supplier line");
        assert_eq!(supplier.amount_xof, 118_000 - 3_000);
        assert_eq!(proposal.total_debit_xof, proposal.total_credit_xof);
        assert_eq!(proposal.total_credit_xof, 118_000);
    }

    /// #192 : assiette = seules lignes de prestations (62/63),
    /// jamais les biens ni le TTC ; inconnu = aucune retenue +
    /// motif explicite ; CI inchangé même avec des faits.
    #[test]
    fn tg_withholding_base_service_lines_only_and_unknown() {
        let mut input = input(
            vec![
                line("L1", Some(100_000), Some(1800), Some(18_000), Some(118_000)),
                line("L2", Some(50_000), Some(1800), Some(9_000), Some(59_000)),
            ],
            vec![suggestion("L1", Some("622")), suggestion("L2", Some("604"))],
            (Some(150_000), Some(27_000), Some(177_000)),
        );
        input.country = CountryCode::Tg;
        input.issue_date = Some("2026-06-15".to_owned());
        input.withholding_facts = Some(withholding_facts());
        let ProposalOutcome::Proposed(proposal) =
            propose_tg_with_mappings(&input, Some(&tg_v2_2_mappings()))
        else {
            panic!("expected proposal");
        };
        assert_eq!(
            proposal.withholding.expect("applied").base_xof,
            100_000,
            "biens 604 exclus de l'assiette"
        );

        let mut unknown = tg_input("622");
        unknown.issue_date = Some("2026-06-15".to_owned());
        let mut facts = withholding_facts();
        facts.subject = None;
        unknown.withholding_facts = Some(facts);
        let ProposalOutcome::Proposed(proposal) =
            propose_tg_with_mappings(&unknown, Some(&tg_v2_2_mappings()))
        else {
            panic!("expected proposal");
        };
        assert!(proposal.withholding.is_none());
        assert_eq!(
            proposal.withholding_motive.expect("motive").code,
            "SUBJECT_UNKNOWN"
        );
        assert!(proposal
            .lines
            .iter()
            .all(|line| line.role != LineRole::Withholding));
        assert_eq!(proposal.total_debit_xof, proposal.total_credit_xof);

        // CI : faits ignorés, aucune ligne de retenue.
        let mut ci = tg_input("622");
        ci.country = CountryCode::Ci;
        ci.withholding_facts = Some(withholding_facts());
        let ProposalOutcome::Proposed(proposal) = propose(&ci) else {
            panic!("expected CI proposal");
        };
        assert!(proposal.withholding.is_none());
        assert!(proposal.withholding_motive.is_none());
    }

    fn tg_input(account: &str) -> PurchaseProposalInput {
        let mut input = input(
            vec![line(
                "L1",
                Some(100_000),
                Some(1800),
                Some(18_000),
                Some(118_000),
            )],
            vec![suggestion("L1", Some(account))],
            (Some(100_000), Some(18_000), Some(118_000)),
        );
        input.country = CountryCode::Tg;
        input
    }

    /// #111 : ventilation de la TVA déductible par nature via les
    /// rôles du pack — classe 2, charges 61, charges 62 et 63,
    /// autres achats. Compte, libellé et montant exact recalculé
    /// par le moteur (18 % de 100 000), écriture équilibrée.
    #[test]
    fn vat_recoverable_ventilated_by_nature_from_pack_roles() {
        let mappings = tg_v2_vat_mappings();
        for (purchase, vat_account, vat_label) in [
            ("2442", "4451", "TVA récupérable sur immobilisations"),
            ("611", "4453", "TVA récupérable sur transport"),
            (
                "622",
                "4454",
                "TVA récupérable sur services extérieurs et autres charges",
            ),
            (
                "6324",
                "4454",
                "TVA récupérable sur services extérieurs et autres charges",
            ),
            ("604", "4452", "TVA récupérable sur achats"),
            ("641", "4452", "TVA récupérable sur achats"),
        ] {
            let outcome = propose_tg_with_mappings(&tg_input(purchase), Some(&mappings));
            let ProposalOutcome::Proposed(proposal) = outcome else {
                panic!("expected proposal for {purchase}, got {outcome:?}");
            };
            assert_eq!(proposal.lines.len(), 3, "purchase {purchase}");
            assert_eq!(proposal.lines[0].account_code, purchase);
            assert_eq!(proposal.lines[0].amount_xof, 100_000);
            assert_eq!(
                proposal.lines[1].account_code, vat_account,
                "purchase {purchase}"
            );
            assert_eq!(proposal.lines[1].amount_xof, 18_000);
            assert_eq!(proposal.lines[1].label.as_deref(), Some(vat_label));
            assert_eq!(proposal.lines[1].role, LineRole::VatInput);
            assert_eq!(
                proposal.lines[1].tax_rule_id.as_deref(),
                Some("TG_VAT_STANDARD")
            );
            assert_eq!(proposal.lines[2].account_code, SUPPLIER_ACCOUNT);
            assert_eq!(proposal.lines[2].amount_xof, 118_000);
            assert_eq!(proposal.total_debit_xof, 118_000);
            assert_eq!(proposal.total_credit_xof, 118_000);
        }
    }

    /// #111 : le compte vient des données du pack, pas du code —
    /// un livre de fixture qui remappe le rôle transport vers un
    /// autre compte du catalogue produit ce compte et ce libellé.
    #[test]
    fn vat_account_comes_from_pack_data_not_hard_coded() {
        let mut mappings = tg_v2_vat_mappings();
        for mapping in &mut mappings.mappings {
            if mapping.role == VatMappingRole::VatRecoverableOther1 {
                mapping.account_code = "4449".to_owned();
                mapping.label = "Libellé fixture transport".to_owned();
            }
        }
        let outcome = propose_tg_with_mappings(&tg_input("611"), Some(&mappings));
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("expected proposal, got {outcome:?}");
        };
        assert_eq!(proposal.lines[1].account_code, "4449");
        assert_eq!(
            proposal.lines[1].label.as_deref(),
            Some("Libellé fixture transport")
        );
        assert_eq!(proposal.total_debit_xof, proposal.total_credit_xof);
    }

    /// #111 : lignes mixtes — 61 et 62/63 produisent deux lignes
    /// TVA distinctes, 62 et 63 se regroupent sur le même compte,
    /// montants exacts et équilibre global.
    #[test]
    fn mixed_natures_group_vat_by_account() {
        let mappings = tg_v2_vat_mappings();
        let mut input = input(
            vec![
                line("L1", Some(100_000), Some(1800), Some(18_000), Some(118_000)),
                line("L2", Some(50_000), Some(1800), Some(9_000), Some(59_000)),
                line("L3", Some(50_000), Some(1800), Some(9_000), Some(59_000)),
            ],
            vec![
                suggestion("L1", Some("611")),
                suggestion("L2", Some("622")),
                suggestion("L3", Some("6324")),
            ],
            (Some(200_000), Some(36_000), Some(236_000)),
        );
        input.country = CountryCode::Tg;
        let outcome = propose_tg_with_mappings(&input, Some(&mappings));
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("expected proposal, got {outcome:?}");
        };
        let vat_lines: Vec<(&str, i64)> = proposal
            .lines
            .iter()
            .filter(|line| line.role == LineRole::VatInput)
            .map(|line| (line.account_code.as_str(), line.amount_xof))
            .collect();
        assert_eq!(vat_lines, [("4453", 18_000), ("4454", 18_000)]);
        assert_eq!(proposal.total_debit_xof, 236_000);
        assert_eq!(proposal.total_credit_xof, 236_000);
    }

    /// Sans livre de mappings (packs v1 courants, historique
    /// figé) : comportement antérieur inchangé, 61 et 62 restent
    /// en 4452 — aucune ventilation prétendue hors pack.
    #[test]
    fn without_vat_mappings_keeps_previous_behaviour() {
        for purchase in ["611", "622", "6324"] {
            let outcome = propose_tg_with_mappings(&tg_input(purchase), None);
            let ProposalOutcome::Proposed(proposal) = outcome else {
                panic!("expected proposal for {purchase}, got {outcome:?}");
            };
            assert_eq!(proposal.lines[1].account_code, VAT_INPUT_ACCOUNT);
            assert_eq!(proposal.lines[1].amount_xof, 18_000);
            assert_eq!(proposal.total_debit_xof, proposal.total_credit_xof);
        }
    }

    #[test]
    fn tg_standard_vat() {
        let mut input = input(
            vec![line(
                "L1",
                Some(10_000),
                Some(1800),
                Some(1_800),
                Some(11_800),
            )],
            vec![suggestion("L1", Some("604"))],
            (Some(10_000), Some(1_800), Some(11_800)),
        );
        input.country = CountryCode::Tg;
        let ProposalOutcome::Proposed(proposal) = propose(&input) else {
            panic!("expected proposal");
        };
        assert_eq!(
            proposal.lines[1].tax_rule_id.as_deref(),
            Some("TG_VAT_STANDARD")
        );
    }

    #[test]
    fn refuses_unselected_or_missing_account() {
        let outcome = propose(&input(
            vec![line(
                "L1",
                Some(100_000),
                Some(1800),
                Some(18_000),
                Some(118_000),
            )],
            vec![suggestion("L1", None)],
            (Some(100_000), Some(18_000), Some(118_000)),
        ));
        assert_eq!(
            refusal_codes(&outcome),
            vec![ProposalRefusalCode::AccountNotSelected]
        );

        let outcome = propose(&input(
            vec![line("L1", Some(100_000), None, None, Some(100_000))],
            Vec::new(),
            (Some(100_000), Some(0), Some(100_000)),
        ));
        assert_eq!(
            refusal_codes(&outcome),
            vec![ProposalRefusalCode::AccountSuggestionMissing]
        );
    }

    /// #105 : seule l'abstention (compte non sélectionné / suggestion
    /// absente) n'est pas un blocage dur ; mêlée à un motif dur,
    /// l'ensemble reste un blocage dur.
    #[test]
    fn abstention_alone_is_not_a_hard_block() {
        let abstention = [
            ProposalRefusal::new(ProposalRefusalCode::AccountNotSelected, "abstention"),
            ProposalRefusal::new(ProposalRefusalCode::AccountSuggestionMissing, "abstention"),
        ];
        assert!(!refusals_are_hard_block(&abstention));
        assert!(abstention.iter().all(|r| r.code.is_abstention()));
        let mut mixed = abstention.to_vec();
        mixed.push(ProposalRefusal::new(
            ProposalRefusalCode::TotalsInconsistent,
            "dur",
        ));
        assert!(refusals_are_hard_block(&mixed));
        for code in [
            ProposalRefusalCode::AccountUnknown,
            ProposalRefusalCode::AccountNotPostable,
            ProposalRefusalCode::AccountClassNotAllowed,
            ProposalRefusalCode::VatNotValidated,
            ProposalRefusalCode::CurrencyNotXof,
        ] {
            assert!(code.is_hard_block(), "{code:?}");
        }
    }

    /// #105, revue Instinct : l'abstention ne masque pas un refus
    /// dur de montant sur la même ligne. Ligne valide couvrant à
    /// elle seule les totaux imprimés + ligne en abstention au HT
    /// illisible (ou nul, ou suggestion absente) : les deux motifs
    /// sont présents et l'ensemble est un blocage dur. La vraie
    /// abstention seule (HT lisible, totaux cohérents) reste sans
    /// motif dur.
    #[test]
    fn abstention_line_amount_is_validated_independently() {
        // Abstention + HT illisible, autre ligne couvrant les totaux.
        let outcome = propose(&input(
            vec![
                line("L1", Some(100_000), Some(1800), Some(18_000), Some(118_000)),
                line("L2", None, None, None, None),
            ],
            vec![suggestion("L1", Some("604")), suggestion("L2", None)],
            (Some(100_000), Some(18_000), Some(118_000)),
        ));
        let codes = refusal_codes(&outcome);
        assert!(
            codes.contains(&ProposalRefusalCode::AccountNotSelected),
            "{codes:?}"
        );
        assert!(
            codes.contains(&ProposalRefusalCode::LineAmountMissing),
            "{codes:?}"
        );
        let ProposalOutcome::Refused(refusals) = &outcome else {
            panic!("expected refusal");
        };
        assert!(refusals_are_hard_block(refusals));
        assert!(refusals.iter().any(|r| {
            r.code == ProposalRefusalCode::LineAmountMissing && r.line_ref.as_deref() == Some("L2")
        }));

        // Suggestion absente + HT nul : même blocage dur.
        let outcome = propose(&input(
            vec![
                line("L1", Some(100_000), None, None, Some(100_000)),
                line("L2", Some(0), None, None, Some(0)),
            ],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(0), Some(100_000)),
        ));
        let codes = refusal_codes(&outcome);
        assert!(
            codes.contains(&ProposalRefusalCode::AccountSuggestionMissing),
            "{codes:?}"
        );
        assert!(
            codes.contains(&ProposalRefusalCode::LineAmountNotPositive),
            "{codes:?}"
        );
        let ProposalOutcome::Refused(refusals) = &outcome else {
            panic!("expected refusal");
        };
        assert!(refusals_are_hard_block(refusals));

        // Vraie abstention seule : HT lisible, aucun motif dur ajouté.
        let outcome = propose(&input(
            vec![
                line("L1", Some(100_000), Some(1800), Some(18_000), Some(118_000)),
                line("L2", Some(50_000), Some(1800), Some(9_000), Some(59_000)),
            ],
            vec![suggestion("L1", Some("604")), suggestion("L2", None)],
            (Some(150_000), Some(27_000), Some(177_000)),
        ));
        assert_eq!(
            refusal_codes(&outcome),
            vec![ProposalRefusalCode::AccountNotSelected]
        );
        let ProposalOutcome::Refused(refusals) = &outcome else {
            panic!("expected refusal");
        };
        assert!(!refusals_are_hard_block(refusals));
    }

    #[test]
    fn refuses_unknown_non_postable_and_wrong_class_accounts() {
        for (account, code) in [
            ("9999", ProposalRefusalCode::AccountUnknown),
            // 601 est dans le catalogue mais non imputable.
            ("601", ProposalRefusalCode::AccountNotPostable),
            // TVA et fournisseur ne sont pas des comptes d'achat.
            ("4452", ProposalRefusalCode::AccountClassNotAllowed),
            ("401", ProposalRefusalCode::AccountClassNotAllowed),
            ("7019", ProposalRefusalCode::AccountClassNotAllowed),
        ] {
            let outcome = propose(&input(
                vec![line("L1", Some(100_000), None, None, Some(100_000))],
                vec![suggestion("L1", Some(account))],
                (Some(100_000), Some(0), Some(100_000)),
            ));
            assert_eq!(refusal_codes(&outcome), vec![code], "account {account}");
        }
    }

    #[test]
    fn refuses_inconsistent_totals() {
        // HT + TVA != TTC
        let outcome = propose(&input(
            vec![line(
                "L1",
                Some(100_000),
                Some(1800),
                Some(18_000),
                Some(118_000),
            )],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(18_000), Some(120_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::TotalsInconsistent));

        // Somme des lignes != total HT
        let outcome = propose(&input(
            vec![line("L1", Some(90_000), None, None, Some(90_000))],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(0), Some(100_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::TotalsInconsistent));

        // Totaux illisibles
        let outcome = propose(&input(
            vec![line("L1", Some(100_000), None, None, Some(100_000))],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), None, Some(100_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::TotalsMissing));
    }

    #[test]
    fn refuses_unvalidated_vat() {
        // TVA imprimée différente du recalcul (18 % de 100 000 = 18 000)
        let outcome = propose(&input(
            vec![line(
                "L1",
                Some(100_000),
                Some(1800),
                Some(17_000),
                Some(117_000),
            )],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(17_000), Some(117_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::VatNotValidated));

        // Taux réduit CI 9 % : vérifié dans le pack courant
        // 2.1.0 depuis le 2026-01-17 (point 1), proposition
        // équilibrée ; avant cette date, refus ; sous le livre
        // historique ci-2026-v1, règle non vérifiée, refus.
        let mut reduced = input(
            vec![line(
                "L1",
                Some(100_000),
                Some(900),
                Some(9_000),
                Some(109_000),
            )],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(9_000), Some(109_000)),
        );
        reduced.issue_date = Some("2026-02-01".to_owned());
        let outcome = propose(&reduced);
        let ProposalOutcome::Proposed(proposal) = outcome else {
            panic!("9 % vérifié proposé, got {outcome:?}");
        };
        assert_eq!(proposal.total_vat_xof, 9_000);
        assert_eq!(proposal.total_debit_xof, 109_000);
        assert_eq!(proposal.total_credit_xof, 109_000);
        reduced.issue_date = Some("2026-01-05".to_owned());
        let outcome = propose(&reduced);
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::VatNotValidated));
        reduced.issue_date = Some("2026-02-01".to_owned());
        let historical = TaxRuleBook::from_yaml(include_str!(
            "../../../country-packs/ci/ci-2026-v1/tax_rules.yaml"
        ))
        .expect("ci v1 tax rules");
        let outcome = propose_purchase_entry(&reduced, &catalog(), &historical);
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::VatNotValidated));

        // Taux sans règle applicable
        let outcome = propose(&input(
            vec![line(
                "L1",
                Some(100_000),
                Some(1000),
                Some(10_000),
                Some(110_000),
            )],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(10_000), Some(110_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::VatNotValidated));

        // Montant de TVA sans taux lisible
        let outcome = propose(&input(
            vec![line("L1", Some(100_000), None, Some(18_000), Some(118_000))],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(18_000), Some(118_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::VatNotValidated));
    }

    #[test]
    fn refuses_currency_quality_and_missing_amounts() {
        let mut foreign = input(
            vec![line("L1", Some(100_000), None, None, Some(100_000))],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(0), Some(100_000)),
        );
        foreign.currency_is_xof = false;
        assert_eq!(
            refusal_codes(&propose(&foreign)),
            vec![ProposalRefusalCode::CurrencyNotXof]
        );

        let mut blurry = input(
            vec![line("L1", Some(100_000), None, None, Some(100_000))],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(0), Some(100_000)),
        );
        blurry.quality_flags = vec!["BLURRY".to_owned()];
        assert_eq!(
            refusal_codes(&propose(&blurry)),
            vec![ProposalRefusalCode::QualityFlagsPresent]
        );

        let outcome = propose(&input(
            vec![line("L1", None, None, None, None)],
            vec![suggestion("L1", Some("604"))],
            (Some(100_000), Some(0), Some(100_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::LineAmountMissing));

        // Avoir (montants négatifs) : refus motivé, pas d'écriture inversée.
        let outcome = propose(&input(
            vec![line(
                "L1",
                Some(-100_000),
                Some(1800),
                Some(-18_000),
                Some(-118_000),
            )],
            vec![suggestion("L1", Some("604"))],
            (Some(-100_000), Some(-18_000), Some(-118_000)),
        ));
        assert!(refusal_codes(&outcome).contains(&ProposalRefusalCode::LineAmountNotPositive));
    }
}
