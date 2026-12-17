# GM-103 — contrats backend publication et checkout

## État

Les deux parties sont implémentées: checkout détaché (session A) et publication distante d’un tag par le transport GM-98 (session B). L’ancien `push_local_tag` / `tags::publish`, qui contournait les confirmations, a été supprimé et n’est pas réintroduit.

## Publication distante (implémentée, session B)

### Contrats IPC

Une seule commande nouvelle; les étapes suivantes réutilisent les commandes GM-98 inchangées, car le snapshot tenu par Rust sait qu’il porte sur un tag.

1. `tag_publish_preview(path, remote, refname) -> LocalPreview` — locale, sans connexion distante, sous le verrou de mutation le temps de la lecture seulement. Remplace tout snapshot push en attente.
2. `push_observe_remote(path, previewToken, operationId) -> Observation` — lecture seule (`ls-remote`) via la destination figée, dans le créneau réseau partagé (événements `push-progress`, annulation `cancel_fetch`).
3. `push_validate_confirmation(path, confirmationToken) -> Confirmation` — revalidation locale complète.
4. `push_confirmed(path, confirmationToken, typedDestination: null, operationId) -> Report` — consomme le token et pousse.
5. `push_recheck_remote(path, verificationToken, operationId) -> RemoteCheck` — relecture explicite après résultat incertain.

`push_local_preview` (branches) refuse toujours une destination `refs/tags/…`. Les DTO branche ne changent pas: `Target` reçoit un champ `tag` absent pour une branche (`name`, `mode`, `object_type`, `target_object_type`, `commit_id`, ce dernier `null` pour un tag d’arbre ou de blob). `Preparation` gagne l’état `already_published`; `confirmable.graph` et `Confirmation.graph` valent `null` pour un tag (aucune analyse d’ascendance: un tag n’a pas de prédécesseur distant).

### Préparation (`Intent::read_tag`)

Fige dans le snapshot: identité du dépôt (`Repository::read`, historique shallow ou grafts refusés), nom exact, ref complète sous `refs/tags/`, OID direct, type d’objet, type et commit pelés, remote choisi explicitement, destination push effective résolue par `Transport::capture` (une seule URL; mirror, helper VCS, receive-pack personnalisé, signature push incompatible, URL multiples refusés comme GM-98), refspec `<oid direct>:refs/tags/<name>`, empreinte de config. Refus: nom vide, caractères de contrôle, `check-ref-format` invalide, ref hors `refs/tags/`, ref absente, symbolique, non résolue ou OID non représentable, remote sans URL ou nom invalide. Un tag d’arbre ou de blob est accepté (aucune cible commit imposée). Le commit pelé n’est jamais substitué à l’objet tag annoté. Aucun upstream ni ref de suivi.

### Observation

Lit exactement `refs/tags/<name>` via la destination figée et compare l’OID direct:

| Distant | Résultat | Token |
|---|---|---|
| absent | `confirmable` | lié au dépôt, tag, OID, destination, état distant `absent` |
| même OID | `already_published`, aucun push | aucun |
| autre OID (même commit pelé compris) | `security_refusal`: « GitMiro never replaces or deletes a remote tag » | aucun |
| lecture impossible | `remote_unknown` (jamais traité comme absent) | aucun |

Avant observation, validation et push, tout est relu (`revalidate` relit tag, config et transport): tag déplacé ou supprimé, autre dépôt, URL modifiée ou autre préparation entre-temps donnent `snapshot_stale`. Le frontend ne transmet que des tokens: il ne peut redéfinir ni destination, ni refspec, ni OID.

### Exécution

Réutilise `push_execute` sans branche spécifique côté transport: config isolée, destination figée, `--porcelain`, `--no-follow-tags`, `--no-signed` seulement si la policy le permet, `--recurse-submodules=no`, `--receive-pack=git-receive-pack`, `push.negotiate=false`, push options neutralisées, hook `pre-push` dans le contexte du dépôt d’origine, contrôle de processus et timeout. Ligne de commande effective: `<oid>:refs/tags/<name>` avec `--force-with-lease=refs/tags/<name>:` (lease vide: la ref doit être absente). Jamais `--tags`, `--follow-tags`, `+`, joker, force brut, suppression, branche ou autre tag. La signature de l’objet tag (dans l’objet) est distincte de la signature push; l’objet signé est transmis octet pour octet. Aucune ref ni config locale n’est modifiée après publication (pas de phase `updating_local_state`).

Résultats (`Report.outcome`, interprétés depuis la sortie porcelain et non le seul code retour): `published` (`*`), `already_up_to_date` (`=`: un autre client a publié le même objet après l’observation; `expected_remote` reste absent, GitMiro ne revendique pas la création), `lease_stale` (`[rejected] (stale info)` ou `(already exists)`: un autre objet est apparu, jamais remplacé), `hook_rejected`, `server_rejected`, `cancelled_before_launch`, `remote_unknown` (interruption, timeout, réponse incomplète). `remote_unknown` conserve le transport confirmé et un token de vérification: `push_recheck_remote` relit la destination d’origine même si la config a changé ensuite, sans retry automatique et sans annoncer de rollback.

### Concurrence

Observation, push et relecture prennent le créneau réseau partagé avec Fetch/Pull/Push (`fetch::Fetches`); le changement de dépôt et les mutations incompatibles sont refusés pendant ce temps, les lectures restent possibles; le verrou de mutation n’est pas tenu pendant le réseau ni pendant l’attente de confirmation. `open_repository` sur le même dépôt (rafraîchissement) ne vide plus le snapshot push ni le token de vérification; seul un changement de dépôt les vide. Cela corrige aussi le cas GM-99 où un rafraîchissement rendait la confirmation `snapshot_stale`.

### Limites

- Fenêtre TOCTOU entre la dernière relecture locale et `git push`: neutralisée côté local par le refspec sur OID figé et la destination figée; côté distant par la lease vide.
- Git 2.39.5 non exécuté: GM-104.

### Preuves (publication)

Tests Rust `src-tauri/src/push_tag_tests.rs` (module de `push_tests.rs`, dépôts éphémères, bare, deux clones, HTTP loopback, clé SSH éphémère):

- `tag_publication_sends_only_the_exact_lightweight_and_signed_tag_objects`: tag léger et annoté signé SSH; configs dangereuses (`push.followTags`, `push.pushOption`, `push.default`, `remote.*.push`) sans effet; serveur avec push options annoncées: aucune reçue; stdin `pre-push` exact; phases exactes; objet signé identique octet pour octet et `git tag -v` valide côté serveur; seules les deux refs tag ajoutées; refs et config locales inchangées; token consommé.
- `existing_remote_tags_are_reported_or_refused_without_any_push`: identique → `already_published`; annoté jumeau sur le même commit et léger différent → refus; serveur inchangé.
- `tag_publication_snapshot_is_bound_to_the_tag_the_repository_and_the_transport`: préparation sans réseau, refus de refs invalides/symboliques/absentes/hors tags, tag d’arbre accepté, tag déplacé/supprimé, autre dépôt, pushurl modifiée, préparation branche qui remplace, token consommé.
- `tag_publication_stays_pinned_when_a_hook_moves_the_tag_and_redirects_the_remote`: `pushInsteadOf`/`insteadOf`, hook qui déplace le tag et redirige: A reçoit l’OID confirmé, B rien.
- `tag_publication_refuses_ambiguous_or_unsupported_transports_and_hides_secrets`.
- `concurrent_remote_tag_creation_is_never_replaced_or_claimed`: objet différent → `lease_stale`, le leur conservé; même objet → `already_up_to_date`.
- `cancelled_tag_publication_is_rechecked_at_its_frozen_destination_without_retry`: annulation avant lancement; interruption → `remote_unknown`; relecture sur A après `set-url` vers B; B jamais écrit.
- `http_tag_publication_can_be_interrupted_without_leaking_the_url` (HTTP loopback, `interrupted_http_push(true)`).
- `tag_publication_holds_the_shared_network_slot_and_blocks_repository_switch`.

Régressions GM-98/GM-99: suite `push` complète (32 tests) et suite Rust entière. E2E Windows: `docs/gm103/evidence/e2e-tags-result.txt` (assertions `publish:` et `refresh:`).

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

### Preuves (checkout)

Tests Rust (`src-tauri/src/tags_tests.rs`, préfixe GM-103): tag léger et annoté sur commits exacts différents de HEAD avec fichiers non suivis/ignorés et refs préservés; tag déplacé ou supprimé après préparation; HEAD ou fichiers modifiés après préparation; jeton absent/faux et préparation altérée; index et worktree sales; collisions non suivie et ignorée; tags arbre/blob/manquant/symbolique et refs hors tags; opération en cours, sparse, worktreeConfig, skip-worktree, assume-unchanged, déjà détachée, commits orphelins; hook `post-checkout` en échec; hook `reference-transaction` refusant HEAD; refs replace; blob promisor manquant non récupéré. `lib.rs`: refus pendant fetch, pull et push. E2E Windows: `docs/gm103/evidence/e2e-tags-result.txt`.
