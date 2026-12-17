# GM-103 — contrats backend publication et checkout

## État

Le checkout détaché est implémenté (session A). Le transport de tags n’est pas encore implémenté (session B). Le chemin actuel `tags::publish` / `push_local_tag` n’est pas équivalent à GM-98 et ne doit pas servir de solution finale.

## Publication distante requise

La publication doit s’appuyer sur `push_transport.rs`, `push.rs` et `push_execute.rs`, avec le même créneau réseau, le même suivi de progression et la même annulation que Fetch/Pull/Push. La préparation fige le dépôt, le remote choisi, l’unique destination push résolue, la ref tag et son OID direct. L’observation utilise uniquement cette destination, en lecture seule, et cible exactement `refs/tags/<name>`.

Après observation, Rust conserve un token lié au snapshot. La confirmation ne reçoit aucun paramètre redéfinissant le remote, la destination, le refspec ou l’OID. Le refspec d’écriture utilise `<confirmed_tag_oid>:refs/tags/<name>` et une lease explicite vide. Une cible absente est confirmable; une cible identique est déjà publiée et ne doit pas provoquer d’écriture; une cible différente est refusée. Une réponse incertaine garde le transport confirmé pour une relecture explicite sans retry.

La résolution doit reprendre les refus GM-98 des destinations multiples et des configurations mirror, push options, receive-pack personnalisé, signature push ou transport ambigu. La destination affichée est masquée; les DTO et événements ne contiennent aucun secret.

## Checkout détaché (implémenté, session A)

### Contrats IPC

- `prepare_tag_checkout(path, refname) -> CheckoutPreparation` — lecture seule, hors verrou de mutation. Erreur si la ref n’existe pas, n’est pas sous `refs/tags/`, est symbolique, non résolue ou ne pèle pas vers un commit (tag d’arbre, de blob, objet manquant).
- `checkout_tag_confirmed(path, preparation, confirmation: { token }) -> RepositorySummary` — sous le verrou de mutation; refusé pendant un pull/push (`no_pull_running`) et un fetch (`no_fetch_running`).

`CheckoutPreparation`: `repository`, `repository_id` (`--absolute-git-dir`), `name`, `refname`, `ref_object_id` (OID direct de la ref, objet tag si annoté), `mode`, `commit_id` (commit pelé), `commit_subject`, `head_branch` (absent si detached), `head_id` (absent si unborn), `blocker` (raison de refus ou `null`), `token`. Le token est le hash Git de: dépôt, identité, ref, OID direct, commit, `Head::token()`, jeton d’état GM-87 (status porcelain v2 + empreinte des fichiers modifiés et non suivis) et `blocker`. Au retour, seuls `repository`, `repository_id`, `refname` et `token` servent: tout est relu et doit redonner le même token, le même OID direct et le même commit; une préparation modifiée par la page est donc refusée.

### Refus (`blocker`, revérifiés à la confirmation)

Réutilise `branches::refusal` (état non vérifiable, merge/cherry-pick/revert/rebase/am/séquenceur/bisect en cours, conflits) et `branches::check_leaving` (HEAD détachée sur des commits qu’aucune ref ne garde). En plus: fichiers suivis modifiés dans l’index ou le worktree; HEAD déjà détachée sur ce commit; `core.sparseCheckout`; `extensions.worktreeConfig`; `core.worktree`; entrées d’index assume-unchanged ou skip-worktree (`ls-files -v`); présence de refs `refs/replace/`.

### Exécution

`git switch --detach --no-overwrite-ignore --no-recurse-submodules --no-progress <commit_id>` sur l’OID confirmé, jamais le nom du tag, avec `GIT_NO_LAZY_FETCH=1` et `GIT_NO_REPLACE_OBJECTS=1`. Aucun force, reset, stash, nettoyage, création de branche ou de ref, récursion de sous-modules. Les hooks configurés (dont `post-checkout` et `reference-transaction`) s’exécutent comme pour une bascule de branche GM-87: GitMiro n’en ajoute ni n’en désactive. Git refuse lui-même, avant toute écriture, d’écraser un fichier non suivi ou ignoré en collision; les fichiers sans collision restent intacts.

Après Git, quel que soit son code: relecture de HEAD, index et worktree (`branches::read`). Résultats: succès si HEAD détachée sur le commit et aucun fichier suivi modifié; « HEAD is detached at … but Git reported an error afterwards … No rollback was attempted » si un hook échoue après la bascule; « Nothing was changed » seulement si l’état relu est identique au snapshot; sinon « Git stopped part-way … No rollback was attempted » avec HEAD et les compteurs relus (cas d’un hook `reference-transaction` qui refuse HEAD après mise à jour du worktree). Aucun rollback n’est tenté ni annoncé.

### Limites

- Fenêtre TOCTOU entre la dernière relecture et `git switch` (programme externe): identique aux actions de branche GM-87; un tag déplacé dans cette fenêtre ne change pas le commit extrait.
- `core.fsmonitor` n’est pas refusé: un démon fsmonitor défaillant pourrait masquer une modification; Git conserve alors la modification au lieu de l’écraser.
- Worktrees liés acceptés (Git gère un HEAD par worktree).
- Git 2.39.5 non exécuté: GM-104.

### Preuves

Tests Rust (`src-tauri/src/tags_tests.rs`, préfixe GM-103): tag léger et annoté sur commits exacts différents de HEAD avec fichiers non suivis/ignorés et refs préservés; tag déplacé ou supprimé après préparation; HEAD ou fichiers modifiés après préparation; jeton absent/faux et préparation altérée; index et worktree sales; collisions non suivie et ignorée; tags arbre/blob/manquant/symbolique et refs hors tags; opération en cours, sparse, worktreeConfig, skip-worktree, assume-unchanged, déjà détachée, commits orphelins; hook `post-checkout` en échec; hook `reference-transaction` refusant HEAD; refs replace; blob promisor manquant non récupéré. `lib.rs`: refus pendant fetch, pull et push. E2E Windows: `docs/gm103/evidence/e2e-tags-result.txt`.

## Preuves manquantes

À ajouter avant GM-103 In Review (publication, session B): tests Rust sur config distante dangereuse, lease et concurrence, signatures de tags byte-for-byte, annulation et état inconnu; E2E Windows publication via `docs/gm103/e2e-tags.mjs`.
