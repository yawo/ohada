-- #166 tour 5 : sérialisation des transitions de session par
-- liaison navigateur. Une ligne de verrou par liaison (hachée) :
-- chaque transition (échange/claim démo, callback Google,
-- déconnexion) la met à jour en début de transaction, ce qui
-- prend un verrou de ligne PostgreSQL (verrou d'écriture SQLite)
-- tenu jusqu'au commit/rollback. `generation` est incrémentée par
-- le callback Google et la déconnexion : un échange/claim démo
-- commencé avant la bascule et débloqué après la voit changer et
-- refuse (409) au lieu de créer une démo concurrente active.
CREATE TABLE browser_binding_locks (
  binding_hash TEXT PRIMARY KEY,
  generation BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL
);
