# GM-99 · Interface de synchronisation confirmée

## Architecture React

- `src/sync.ts` reflète les DTO sérialisés par GM-97 et GM-98, les identifiants d'opération, l'écoute filtrée des progressions et les libellés de résultats. Les propriétés Rust restent en `snake_case`; les arguments de commande Tauri sont en `camelCase`.
- `src/SyncActions.tsx` ajoute Pull et Push dans la sidebar des références et remplace les menus manquants de la version React par des boutons explicites. Le composant ne reconstruit aucun snapshot, OID distant ou jeton d'autorisation.
- `src/App.tsx` partage le verrou d'interface des mutations, empêche dépôt/changement de branche/concurrence réseau pendant pull/push et relance les lectures après les opérations pouvant modifier l'état du dépôt. Le rafraîchissement différé existant préserve brouillon, amend, filtre, diff et sélection.
- `src/App.css` garde la présentation et les dialogues de GM-94/GM-89; les détails longs (URL, refspec, OID) peuvent revenir à la ligne.
- `tests/sync.test.mjs` couvre les wrappers IPC/progression et le traitement de tous les résultats Pull connus.

## Contrats IPC

Pull : `pull_preview(path)`; `pull_branch(path, branchesToken, remotesToken, operationId, refname, expectedId, upstreamId)`; `confirm_pull(path, operationId, upstreamId)`; événements `pull-progress`; annulation par `cancel_fetch(operationId)`.

Push : `push_local_preview(path, request)` avec les champs Rust `remote`, `destination`, `mode`, `set_upstream`; `push_observe_remote(path, previewToken, operationId)`; `push_validate_confirmation(path, confirmationToken, typedDestination)`; `push_confirmed(path, confirmationToken, typedDestination, operationId)`; `push_recheck_remote(path, verificationToken, operationId)`; événements `push-progress`; annulation par `cancel_fetch(operationId)`.

Chaque aperçu est gardé avec le chemin du dépôt, l'intention et le jeton rendu par Rust. Les opérations utilisent un nouvel identifiant aléatoire; reconfirmation pull conserve l'identifiant du `needs_confirmation` d'origine. Les événements étrangers sont ignorés. Les listeners sont installés avant les commandes avec progression et retirés dans `finally`.

## Parcours et résultats

- Pull affiche HEAD, branche, URL effective masquée, remote/upstream, OID de suivi connu au dernier fetch, ahead/behind et commits entrants. Aucune opération réseau n'est faite par ouverture du dialogue. Après confirmation, les phases fetch/verifying/fast-forwarding sont présentées sans pourcentage inventé. Après `needs_confirmation`, le nouvel OID et les commits sont affichés; la confirmation exacte appelle `confirm_pull` sans fetch supplémentaire. Divergence, historique sans ancêtre, upstream supprimé, refus, erreurs/cancel du fetch, intégration échouée et état inconnu ont des résultats distincts. Fetch et intégration locale restent séparés; `ORIG_HEAD` et worktree non propre sont exposés.
- Push local prépare uniquement le snapshot local. L'utilisateur doit ensuite demander une observation distante, puis valider les détails et confirmer l'écriture. Remote, URL push masquée, destination `refs/heads`, refspec, OID source/distant, état upstream, relation et commits sont présentés. Publication ne choisit pas `origin` quand aucune config ne propose de remote. L'upstream reste opt-in. Une divergence des destinations fetch/push désactive cette option et exige une nouvelle préparation sans upstream.
- Force-with-lease a un mode/action séparé, avertit de la réécriture, nomme la lease et les commits qui sortiront de la branche, et requiert le nom exact sous `refs/heads/`. Une lease périmée produit un refus visible; aucune mise à jour ou nouvelle tentative implicite.
- Les résultats distants et locaux (tracking/upstream) sont séparés. `remote_unknown` dit que la réception serveur est inconnue et propose uniquement `push_recheck_remote`; les comparaisons décrivent l'état observé à cet instant. L'observation distante est en lecture seule : elle ne recharge pas les snapshots branches/remotes, ce qui invaliderait le jeton de confirmation juste obtenu.
- Cancel reste en attente jusqu'au rapport Rust. Quand `cancellable=false`, la phase non interruptible est indiquée. Une annulation tardive ne prétend pas annuler un changement déjà appliqué.

## Raccourcis et accessibilité

Ctrl+U ouvre Pull; Ctrl+P ouvre Push. Aucun raccourci ne confirme l'opération. Ils n'ouvrent pas un second dialogue par-dessus un dialogue déjà ouvert. Cancel reçoit le focus initial, Escape passe par Cancel, la fermeture restitue le focus à l'initiateur, et les progrès/résultats utilisent `role=status` ou `role=alert`. Boutons et contrôles sont désactivés pendant les phases correspondantes.

## Écarts Kotlin/Rust

Kotlin lançait pull merge/rebase et pouvait auto-stash; l'interface Rust expose seulement fast-forward, refuse les changements suivis et demande une reconfirmation quand le serveur a avancé. Kotlin pouvait choisir implicitement `origin`, pousser tags ou force brut; React demande un remote et une destination explicites, n'ajoute pas les tags et ne propose qu'un force-with-lease confirmé. Ces limites suivent le contrat GM-96 et GM-97/98.

## Décisions d'implémentation

- Le parcours Push utilise deux gestes visibles après observation : validation backend read-only, puis bouton d'écriture. Cela garde séparés préparation, validation de confirmation et transfert.
- Les changements des jetons branches/remotes invalident les aperçus visibles. Rust refait les validations finales; un refus reste récupérable en rechargeant l'aperçu.
- Après une reconfirmation D4, le composant conserve le résumé d'aperçu retourné tout en laissant Rust valider son pending record. Les lectures post-op sont rafraîchies après les commandes de mutation et de vérification; `push_observe_remote` ne change aucun état local et conserve donc les jetons de confirmation sans recharger les listes.
- Le discriminant Rust de `Preparation` est `state` (comme `RemoteRef`), pas `kind`; l'alignement du DTO React a été vérifié en release pendant le parcours d'observation.
- Aucune modification backend n'a été nécessaire.

## Validation

- `npm test`: 67 tests passés, 0 échec; les trois tests GM-99 sont dans `tests/sync.test.mjs`.
- `npm run build`: réussi.
- `cargo fmt --check`: réussi. `cargo clippy --all-targets -- -D warnings`: réussi. `cargo test`: 294 passés, 0 échec, 1 ignoré (Windows).
- `git diff --check` et `node --check docs/gm99/e2e-sync.mjs`: réussis.
- Windows Release, deux clones indépendants, un dépôt bare temporaire servi par `git-http-backend` sur HTTP loopback: `node docs/gm99/e2e-sync.mjs src-tauri/target/release/gitmiro.exe docs/gm99/shots`, 14/14 contrôles passés. Le scénario vérifie les effets réels du fast-forward et des deux pushes sur les OID locaux/distants, le refus d'une lease périmée sans retry puis un force-with-lease après nouvelle confirmation.
- Captures enregistrées: [Pull preview](gm99/shots/pull-preview.png), [Pull reconfirmation](gm99/shots/pull-reconfirmation.png), [Push preview](gm99/shots/push-preview.png), [Push observation](gm99/shots/push-observation.png), [Force confirmation](gm99/shots/force-confirmation.png), [Lease périmée](gm99/shots/force-lease-stale.png), [Force-with-lease réussi](gm99/shots/force-lease-success.png), [Thème clair](gm99/shots/sync-light.png), [Thème sombre](gm99/shots/sync-dark.png).

## Limites restantes avant GM-100

Le scénario ciblé GM-99 couvre les gestes principaux sur une app Release, deux clones et un bare sur HTTP loopback. L'E2E global de la Story, tests de plateforme Unix, revues uniques Code/Ponytail et CI de PR non-draft appartiennent à GM-100 et ne sont pas démarrés ici. Les tests fonctionnels n'ont pas utilisé le réseau public ni un dépôt utilisateur. La PR #13 reste draft.
