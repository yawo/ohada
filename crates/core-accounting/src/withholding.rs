//! Retenues à la source TG art. 98/99 LPF (#192) : décision pure.
//!
//! Taux et règles viennent du livre fiscal du pack résolu
//! (`TG_WITHHOLDING_ART99_3/5/20`, `TG_WITHHOLDING_ART98_NON_RESIDENT`,
//! vérifiées), le compte vient du mapping du pack par rôle
//! (`TG_WITHHOLDING_ART99_RESIDENT` / `TG_WITHHOLDING_ART98_NON_RESIDENT`,
//! compte collectif 447 confirmé par écrit par l'expert togolais).
//! Aucun taux, seuil ni compte en dur ici : seuls les identifiants de
//! règle/rôle du pack sont nommés, comme pour la TVA.
//!
//! Faits d'entrée : le marquage « assujetti » et la résidence sont
//! saisis par le cabinet sur le tiers (`withholding_subject`,
//! `is_resident`), jamais déduits par l'IA. L'attestation, la
//! dispense et le NIF viennent de l'extraction v2
//! (`tax_evidence`). Inconnu (assujetti ou résidence non renseignés)
//! = aucune retenue, motif explicite, correction humaine possible
//! en revue HITL (ADR-001 : toujours `PENDING_HITL`).

use crate::country_pack::{VatAccountMappingBook, VatMappingRole};
use crate::model::Xof;
use crate::tax::{TaxRuleBook, TaxRuleKind};
use serde::Serialize;

/// Statut d'attestation de régularité fiscale lu sur la pièce
/// (extraction v2 `tax_evidence.attestation.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttestationFact {
    /// Présente, date d'expiration lisible (validité revérifiée
    /// contre la date du document par le moteur).
    PresentValidDate,
    PresentExpired,
    PresentDateUnreadable,
    Absent,
    NotApplicable,
}

impl AttestationFact {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PresentValidDate => "PRESENT_VALID_DATE",
            Self::PresentExpired => "PRESENT_EXPIRED",
            Self::PresentDateUnreadable => "PRESENT_DATE_UNREADABLE",
            Self::Absent => "ABSENT",
            Self::NotApplicable => "NOT_APPLICABLE",
        }
    }
}

/// Faits nécessaires à la décision, assemblés par l'appelant :
/// cabinet (tiers) + extraction (attestation/dispense/NIF).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithholdingFacts {
    pub third_party_id: Option<String>,
    pub supplier_name: Option<String>,
    /// Marquage cabinet : `None` = inconnu (aucune retenue).
    pub subject: Option<bool>,
    /// Résidence cabinet : `None` = inconnue (aucune retenue).
    pub is_resident: Option<bool>,
    pub attestation: AttestationFact,
    pub attestation_reference: Option<String>,
    pub attestation_expiry: Option<String>,
    pub attestation_confidence_bp: Option<u16>,
    /// NIF du prestataire présent (tiers cabinet ou pièce).
    pub has_nif: bool,
    /// Dispense présente et en cours de validité à la date du
    /// document (extraction v2 `tax_evidence.exemptions`).
    pub exemption_valid: bool,
    pub exemption_reference: Option<String>,
    /// Plusieurs tiers du cabinet correspondent au fournisseur
    /// (NIF ou nom) : aucun n'est choisi par l'ordre des lignes,
    /// aucune retenue, l'humain tranche en revue.
    pub match_ambiguous: bool,
}

/// Motif structuré et auditable de la décision (appliquée ou non) :
/// règle, taux, assiette et faits qui l'ont déterminée.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WithholdingMotive {
    pub code: String,
    pub message: String,
    pub rule_id: Option<String>,
    pub rate_bp: Option<u32>,
    pub base_xof: i64,
    pub attestation_status: String,
    pub attestation_expiry: Option<String>,
    pub has_nif: bool,
    pub is_resident: Option<bool>,
    pub subject: Option<bool>,
    pub confidence_bp: Option<u16>,
}

/// Retenue appliquée : ligne créditrice au compte du mapping pack,
/// contrepartie fournisseur réduite d'autant (équilibre exact).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WithholdingDecision {
    /// `ART99` (résident) ou `ART98` (non-résident).
    pub nature: String,
    pub rule_id: String,
    pub rate_bp: u32,
    pub base_xof: i64,
    pub amount_xof: i64,
    pub account_code: String,
    pub account_label: String,
    pub mapping_id: String,
    pub third_party_id: Option<String>,
    pub supplier_name: Option<String>,
    /// Annexe nominative obligatoire au versement (20 % art. 99
    /// sans NIF ni attestation valable).
    pub annexe_nominative_required: bool,
    /// Échéance de reversement (YYYY-MM-DD) : 15 du mois suivant
    /// (art. 99), dernier jour du mois suivant (art. 98, versement
    /// dans le mois qui suit le paiement).
    pub deadline: String,
    pub motive: WithholdingMotive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithholdingOutcome {
    Applied(Box<WithholdingDecision>),
    /// Aucune retenue, motif explicite toujours porté.
    None(WithholdingMotive),
}

fn motive(
    facts: &WithholdingFacts,
    code: &str,
    message: impl Into<String>,
    base_xof: i64,
) -> WithholdingMotive {
    WithholdingMotive {
        code: code.to_owned(),
        message: message.into(),
        rule_id: None,
        rate_bp: None,
        base_xof,
        attestation_status: facts.attestation.as_str().to_owned(),
        attestation_expiry: facts.attestation_expiry.clone(),
        has_nif: facts.has_nif,
        is_resident: facts.is_resident,
        subject: facts.subject,
        confidence_bp: facts.attestation_confidence_bp,
    }
}

/// Dernier jour du mois (année, mois 1-12).
fn last_day(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 28,
    }
}

/// Échéance de reversement pour une retenue du mois `YYYY-MM`
/// (ou date `YYYY-MM-DD`) : art. 99 au plus tard le 15 du mois
/// suivant ; art. 98 dans le mois suivant (dernier jour).
pub fn withholding_deadline(nature: &str, period: &str) -> Option<String> {
    let year: i64 = period.get(0..4)?.parse().ok()?;
    let month: i64 = period.get(5..7)?.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let day = if nature == "ART98" {
        last_day(next_year, next_month)
    } else {
        15
    };
    Some(format!("{next_year:04}-{next_month:02}-{day:02}"))
}

/// Décide la retenue TG pour une assiette brute HT de prestations
/// déjà calculée par l'appelant (lignes de services). Fonction
/// pure : aucun accès base, aucune écriture.
pub fn decide_tg_withholding(
    facts: &WithholdingFacts,
    base_ht_xof: i64,
    document_date: &str,
    tax_book: &TaxRuleBook,
    mappings: Option<&VatAccountMappingBook>,
) -> WithholdingOutcome {
    let none = |code: &str, message: String| {
        WithholdingOutcome::None(motive(facts, code, message, base_ht_xof))
    };
    if facts.match_ambiguous {
        return none(
            "THIRD_PARTY_AMBIGUOUS",
            "Plusieurs tiers du cabinet correspondent à ce fournisseur : aucune retenue proposée, identifier le prestataire en revue.".to_owned(),
        );
    }
    match facts.subject {
        None => {
            return none(
                "SUBJECT_UNKNOWN",
                "Assujettissement à la retenue inconnu (tiers non marqué par le cabinet) : aucune retenue proposée, à corriger en revue si le prestataire est assujetti.".to_owned(),
            )
        }
        Some(false) => {
            return none(
                "NOT_SUBJECT",
                "Prestataire marqué non assujetti à la retenue par le cabinet : aucune retenue.".to_owned(),
            )
        }
        Some(true) => {}
    }
    let Some(is_resident) = facts.is_resident else {
        return none(
            "RESIDENCE_UNKNOWN",
            "Résidence du prestataire inconnue (tiers non renseigné par le cabinet) : aucune retenue proposée, art. 98/99 indéterminable.".to_owned(),
        );
    };
    if facts.exemption_valid {
        return none(
            "EXEMPTION",
            "Dispense de retenue en cours de validité sur la pièce : aucune retenue (motif dispense).".to_owned(),
        );
    }
    if base_ht_xof <= 0 {
        return none(
            "NO_SERVICE_BASE",
            "Aucune ligne de prestation (charges 61/62/63) dans la proposition : assiette de retenue nulle, aucune retenue.".to_owned(),
        );
    }

    // Choix de la règle du pack selon les faits. Jamais 3 % avec
    // une attestation expirée, illisible ou expirant avant la date
    // du document.
    let attestation_valid = facts.attestation == AttestationFact::PresentValidDate
        && facts
            .attestation_expiry
            .as_deref()
            .is_some_and(|expiry| expiry >= document_date);
    let (nature, rule_id, role, annexe, code, message) = if !is_resident {
        (
            "ART98",
            "TG_WITHHOLDING_ART98_NON_RESIDENT",
            VatMappingRole::TgWithholdingArt98NonResident,
            false,
            "NON_RESIDENT_ART98",
            "Prestataire non-résident assujetti : retenue art. 98 LPF sur le brut HT, versement dans le mois suivant (convention fiscale à vérifier au cas par cas, jamais présumée).",
        )
    } else if attestation_valid {
        (
            "ART99",
            "TG_WITHHOLDING_ART99_3",
            VatMappingRole::TgWithholdingArt99Resident,
            false,
            "RESIDENT_VALID_ATTESTATION",
            "Prestataire résident assujetti avec attestation de régularité fiscale valable à la date du document : retenue art. 99 LPF au taux réduit du pack, sur le brut HT.",
        )
    } else if facts.has_nif {
        (
            "ART99",
            "TG_WITHHOLDING_ART99_5",
            VatMappingRole::TgWithholdingArt99Resident,
            false,
            "RESIDENT_NIF_ONLY",
            "Prestataire résident assujetti avec NIF mais sans attestation valable (absente, expirée ou illisible) : retenue art. 99 LPF au taux intermédiaire du pack, sur le brut HT.",
        )
    } else {
        (
            "ART99",
            "TG_WITHHOLDING_ART99_20",
            VatMappingRole::TgWithholdingArt99Resident,
            true,
            "RESIDENT_NO_NIF_NO_ATTESTATION",
            "Prestataire résident assujetti sans NIF ni attestation valable : retenue art. 99 LPF au taux plein du pack, sur le brut HT, annexe nominative obligatoire au versement.",
        )
    };

    let Some(rule) = tax_book
        .rules
        .iter()
        .find(|rule| rule.id == rule_id && rule.kind == TaxRuleKind::Withholding && rule.verified)
    else {
        return none(
            "RULE_UNAVAILABLE",
            format!(
                "Règle de retenue {rule_id} absente ou non vérifiée dans le pack résolu : aucune retenue calculée, correction humaine requise."
            ),
        );
    };
    let Some(mapping) = mappings.and_then(|book| book.find(role)) else {
        return none(
            "MAPPING_UNAVAILABLE",
            format!(
                "Aucun mapping de retenue {role:?} dans le pack résolu (pack antérieur à #192 en relecture) : aucune retenue comptabilisée sans donnée de pack."
            ),
        );
    };
    if !mapping.verified {
        return none(
            "MAPPING_UNVERIFIED",
            format!(
                "Mapping de retenue {} non vérifié : aucune retenue comptabilisée sans validation.",
                mapping.id
            ),
        );
    }
    let amount = match rule.calculate_tax(Xof(base_ht_xof)) {
        Ok(amount) => amount.0,
        Err(error) => {
            return none(
                "CALCULATION_FAILED",
                format!("Calcul de la retenue impossible ({error}) : aucune retenue."),
            )
        }
    };
    let mut motive = motive(facts, code, message.to_owned(), base_ht_xof);
    motive.rule_id = Some(rule.id.clone());
    motive.rate_bp = rule.rate_bp;
    if amount <= 0 {
        motive.code = "AMOUNT_ROUNDS_TO_ZERO".to_owned();
        motive.message = format!(
            "Retenue {} arrondie à 0 XOF sur une assiette de {base_ht_xof} XOF : aucune ligne de retenue.",
            rule.id
        );
        return WithholdingOutcome::None(motive);
    }
    let deadline = withholding_deadline(nature, document_date).unwrap_or_default();
    WithholdingOutcome::Applied(Box::new(WithholdingDecision {
        nature: nature.to_owned(),
        rule_id: rule.id.clone(),
        rate_bp: rule.rate_bp.unwrap_or(0),
        base_xof: base_ht_xof,
        amount_xof: amount,
        account_code: mapping.account_code.clone(),
        account_label: mapping.label.clone(),
        mapping_id: mapping.id.clone(),
        third_party_id: facts.third_party_id.clone(),
        supplier_name: facts.supplier_name.clone(),
        annexe_nominative_required: annexe,
        deadline,
        motive,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CountryCode;

    fn book() -> TaxRuleBook {
        TaxRuleBook::for_country(CountryCode::Tg).expect("tg book")
    }
    fn mappings() -> VatAccountMappingBook {
        VatAccountMappingBook::from_yaml(include_str!(
            "../../../country-packs/tg/tg-2026-v2-2/vat_account_mappings.yaml"
        ))
        .expect("tg v2-2 mappings")
    }
    fn facts() -> WithholdingFacts {
        WithholdingFacts {
            third_party_id: Some("tp-fictif".to_owned()),
            supplier_name: Some("Prestataire Fictif".to_owned()),
            subject: Some(true),
            is_resident: Some(true),
            attestation: AttestationFact::PresentValidDate,
            attestation_reference: Some("ATT-FICTIVE".to_owned()),
            attestation_expiry: Some("2026-12-31".to_owned()),
            attestation_confidence_bp: Some(9_500),
            has_nif: true,
            exemption_valid: false,
            exemption_reference: None,
            match_ambiguous: false,
        }
    }
    fn decide(facts: &WithholdingFacts, base: i64) -> WithholdingOutcome {
        decide_tg_withholding(facts, base, "2026-06-15", &book(), Some(&mappings()))
    }
    fn applied(outcome: WithholdingOutcome) -> WithholdingDecision {
        match outcome {
            WithholdingOutcome::Applied(decision) => *decision,
            WithholdingOutcome::None(motive) => panic!("expected applied, got {motive:?}"),
        }
    }
    fn none_code(outcome: WithholdingOutcome) -> String {
        match outcome {
            WithholdingOutcome::None(motive) => motive.code,
            WithholdingOutcome::Applied(decision) => {
                panic!("expected none, got {decision:?}")
            }
        }
    }

    #[test]
    fn four_rules_from_pack_with_collective_account() {
        let d = applied(decide(&facts(), 100_000));
        assert_eq!(d.rule_id, "TG_WITHHOLDING_ART99_3");
        assert_eq!(d.rate_bp, 300);
        assert_eq!(d.amount_xof, 3_000);
        assert_eq!(d.account_code, "447");
        assert_eq!(d.deadline, "2026-07-15");
        assert!(!d.annexe_nominative_required);

        let mut f = facts();
        f.attestation = AttestationFact::Absent;
        f.attestation_expiry = None;
        let d = applied(decide(&f, 100_000));
        assert_eq!(d.rule_id, "TG_WITHHOLDING_ART99_5");
        assert_eq!(d.amount_xof, 5_000);

        f.has_nif = false;
        let d = applied(decide(&f, 100_000));
        assert_eq!(d.rule_id, "TG_WITHHOLDING_ART99_20");
        assert_eq!(d.amount_xof, 20_000);
        assert!(d.annexe_nominative_required);

        let mut f = facts();
        f.is_resident = Some(false);
        let d = applied(decide(&f, 100_000));
        assert_eq!(d.nature, "ART98");
        assert_eq!(d.rule_id, "TG_WITHHOLDING_ART98_NON_RESIDENT");
        assert_eq!(d.amount_xof, 20_000);
        assert_eq!(d.account_code, "447");
        assert_eq!(d.deadline, "2026-07-31");
    }

    #[test]
    fn rounding_boundaries() {
        // 3 % : 49 -> 1, 50 -> 2 (demi supérieur), 51 -> 2.
        for (base, expected) in [(49, 1), (50, 2), (51, 2)] {
            assert_eq!(applied(decide(&facts(), base)).amount_xof, expected);
        }
        // 5 % : 9 -> 0 (aucune ligne), 10 -> 1, 11 -> 1.
        let mut f = facts();
        f.attestation = AttestationFact::Absent;
        assert_eq!(none_code(decide(&f, 9)), "AMOUNT_ROUNDS_TO_ZERO");
        assert_eq!(applied(decide(&f, 10)).amount_xof, 1);
        assert_eq!(applied(decide(&f, 11)).amount_xof, 1);
        // 20 % : 2 -> 0, 3 -> 1, 4 -> 1.
        f.has_nif = false;
        assert_eq!(none_code(decide(&f, 2)), "AMOUNT_ROUNDS_TO_ZERO");
        assert_eq!(applied(decide(&f, 3)).amount_xof, 1);
        assert_eq!(applied(decide(&f, 4)).amount_xof, 1);
    }

    #[test]
    fn expired_unreadable_absent_never_three_percent() {
        for (status, expiry) in [
            (AttestationFact::PresentExpired, Some("2026-01-01")),
            (AttestationFact::PresentDateUnreadable, None),
            (AttestationFact::Absent, None),
            // Statut « valable » mais expiration avant le document.
            (AttestationFact::PresentValidDate, Some("2026-06-14")),
        ] {
            let mut f = facts();
            f.attestation = status;
            f.attestation_expiry = expiry.map(str::to_owned);
            assert_eq!(
                applied(decide(&f, 100_000)).rule_id,
                "TG_WITHHOLDING_ART99_5",
                "{status:?}"
            );
            f.has_nif = false;
            assert_eq!(
                applied(decide(&f, 100_000)).rule_id,
                "TG_WITHHOLDING_ART99_20",
                "{status:?}"
            );
        }
        // Expiration le jour même du document : valable.
        let mut f = facts();
        f.attestation_expiry = Some("2026-06-15".to_owned());
        assert_eq!(
            applied(decide(&f, 100_000)).rule_id,
            "TG_WITHHOLDING_ART99_3"
        );
    }

    #[test]
    fn unknown_unmarked_exempt_no_withholding() {
        let mut f = facts();
        f.subject = None;
        assert_eq!(none_code(decide(&f, 100_000)), "SUBJECT_UNKNOWN");
        f.subject = Some(false);
        assert_eq!(none_code(decide(&f, 100_000)), "NOT_SUBJECT");
        f.subject = Some(true);
        f.is_resident = None;
        assert_eq!(none_code(decide(&f, 100_000)), "RESIDENCE_UNKNOWN");
        f.is_resident = Some(true);
        f.exemption_valid = true;
        assert_eq!(none_code(decide(&f, 100_000)), "EXEMPTION");
        f.exemption_valid = false;
        assert_eq!(none_code(decide(&f, 0)), "NO_SERVICE_BASE");
    }

    #[test]
    fn old_pack_without_mapping_no_withholding() {
        let old = VatAccountMappingBook::from_yaml(include_str!(
            "../../../country-packs/tg/tg-2026-v2-1/vat_account_mappings.yaml"
        ))
        .expect("tg v2-1 mappings");
        let outcome = decide_tg_withholding(&facts(), 100_000, "2026-06-15", &book(), Some(&old));
        assert_eq!(none_code(outcome), "MAPPING_UNAVAILABLE");
    }

    #[test]
    fn deadlines() {
        assert_eq!(
            withholding_deadline("ART99", "2026-12-20").as_deref(),
            Some("2027-01-15")
        );
        assert_eq!(
            withholding_deadline("ART98", "2026-01-31").as_deref(),
            Some("2026-02-28")
        );
        assert_eq!(
            withholding_deadline("ART98", "2024-01-15").as_deref(),
            Some("2024-02-29")
        );
    }
}
