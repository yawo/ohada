-- #197 : raisons VAT_ON_NON_LIABLE_TENANT (bloquante) et
-- THIRD_PARTY_FILE_MISMATCH (avertissement).
-- PostgreSQL : remplacement du CHECK sur reason_code (nom retrouvé
-- dynamiquement, comme 0015/0032).
DO $$
DECLARE constraint_name TEXT;
BEGIN
  SELECT conname INTO constraint_name
  FROM pg_constraint
  WHERE conrelid = 'hitl_reasons'::regclass
    AND contype = 'c'
    AND pg_get_constraintdef(oid) LIKE '%reason_code%';
  IF constraint_name IS NOT NULL THEN
    EXECUTE format('ALTER TABLE hitl_reasons DROP CONSTRAINT %I', constraint_name);
  END IF;
END $$;
ALTER TABLE hitl_reasons ADD CONSTRAINT hitl_reasons_reason_code_check
  CHECK (reason_code IN (
    'LOW_CONFIDENCE',
    'MISSING_E_INVOICE',
    'SUPPLIER_UNKNOWN_NO_TAX_ID',
    'TAX_ATTESTATION_EXPIRED',
    'AMOUNT_OVER_THRESHOLD',
    'UNVERIFIED_TAX_RULE',
    'ACCOUNT_NOT_IN_CANDIDATES',
    'PROPOSAL_UNBALANCED',
    'MOBILE_MONEY_SPLIT_UNCERTAIN',
    'EXTRACTION_INCONSISTENT',
    'HUMAN_VALIDATION_REQUIRED',
    'WITHHOLDING_REVIEW',
    'VAT_ON_NON_LIABLE_TENANT',
    'THIRD_PARTY_FILE_MISMATCH'
  ));
