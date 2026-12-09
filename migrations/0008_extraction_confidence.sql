ALTER TABLE extractions
  ADD COLUMN confidence_bp INTEGER CHECK (confidence_bp BETWEEN 0 AND 10000);
