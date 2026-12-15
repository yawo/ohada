.PHONY: migrate-sqlite migrate-pg check-migrations

migrate-sqlite:
	python3 scripts/migrate.py sqlite

migrate-pg:
	python3 scripts/migrate.py pg

check-migrations:
	python3 scripts/migrate.py check

.PHONY: baseline
baseline:
	bash scripts/baseline.sh
