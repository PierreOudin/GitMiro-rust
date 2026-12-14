# GM-100 — Validation globale et stabilisation de US5.5

État : validation locale effectuée sur Windows, WSL Rust et Debian. **GM-100 reste In Progress / Quality Gate Not Started** : Node/npm ne sont pas installés dans le WSL disponible, donc `npm test` et `npm run build` n’y ont pas pu être lancés. La CI finale n’a pas été déclenchée et la PR reste en draft.

Branche : `feat/GM-84-branch-sync`; base locale de comparaison : `92a1dbe8943d5ec10238f5973139147a1aa7aaaa`. Le correctif produit final est `8c2e813ee0d2a69631c5102740d3e31ac92bf8e1`. Un commit de documentation/evidence suivra; son SHA sera celui proposé à la CI et consigné dans Notion et dans la PR après publication.

## Checklist et matrice des critères

Les tests déjà présents ont été conservés. Les tests GM-97/98 et les sondes GM-96 sont détaillés dans [audit GM-96](gm96-branch-sync-audit.md), [contrat pull GM-97](gm97-pull-backend.md), [contrat push GM-98](gm98-push-backend.md), [progression GM-98](gm98/progress.md) et [UI GM-99](gm99-sync-ui.md). Les fichiers de preuves reproductibles ajoutés pour GM-100 sont dans `docs/gm100/`.

| Critère | Implémentation | Tests / preuves | Limite | Résultat |
| --- | --- | --- | --- | --- |
| GM-84 : seule une PR/branche US5.5; portée limitée au pull/push; cohérence Kotlin/Rust documentée | Contrats GM-96 à GM-99 et UI Rust; aucune fonctionnalité US5.6/US5.2 | Audit de parité cité ci-dessus; diff `92a1dbe8..HEAD` | Rust ne reproduit pas les comportements Kotlin risqués décrits ci-dessous | Pass |
| GM-96 : fetch explicite, OID exact, refspecs positifs/négatifs, refs de suivi, absence de mutation des autres branches/tags | `fetch.rs`, `pull.rs`, `push.rs`, `push_transport.rs` | 21 tests pull; probes GM-96/97/98 en Docker Git 2.39.5 | Comportement des serveurs externes non testé | Pass |
| Pull déjà synchronisé / branche locale en avance | `pull::preview`, `pull::pull` | `pull_tests.rs`; E2E Release; résultat vérifié aux refs/OID | — | Pass |
| Pull fast-forward vers l’OID confirmé; divergence et aucun ancêtre commun | fetch exact puis `merge --ff-only` de l’OID; graph check avant écriture | tests pull; E2E D4; HEAD local == OID distal observé | — | Pass |
| Pull upstream absent/supprimé, HEAD détachée, branche sans commit | blocage de preview et refus avant fetch | cas de refus du test `refuses_before_the_fetch_what_it_cannot_pull_safely` et matrices associées dans GM-97 | — | Pass |
| Pull avec index/worktree modifiés, non suivis/ignorés en collision | `merge --ff-only`, aucun auto-stash; contrôles d’état avant intégration | tests GM-97 sur staged/unstaged et collisions; états contrôlés dans fixtures | Aucun scénario utilisateur réel | Pass |
| Pull opérations incompatibles, refspec personnalisé/négatif, destinations ambiguës, protection autres branches/tags | validation du remote/upstream et des refspecs; merge uniquement de la branche courante | tests GM-97 (rejections, custom single refspec, tags/refs); probes | — | Pass |
| Pull sans auto-stash, merge non-FF ni rebase implicite; overrides de config Git dangereuse | commandes explicites fast-forward-only et neutralisation des options wideners | test `overrides_pull_and_merge_settings_that_would_widen_the_fast_forward`; tests de config | — | Pass |
| Pull D4 si le distant avance; snapshot périmé refusé; nouvel OID reconfirmé sans fetch supplémentaire | record pending à usage unique, OID exact fetché et `confirm_pull` sans fetch | E2E Release : compteur upload-pack stable à la confirmation; tests snapshots/jetons | Événements race couverts par tests Rust | Pass |
| Pull annulation avant/pendant fetch, phase locale non-interruptible, hook/timeout/erreur après effets partiels | slot partagé `Fetches`; phase locale protégée par verrou; rapports fetch/intégration séparés, `ORIG_HEAD` et état atteint lus | tests d’annulation/timeout/fetch partiel GM-97; sondes HTTP; examen de l’UI GM-97 | Hook non exécuté dans E2E UI spécifique | Pass (Rust); limite UI documentée |
| Push normal : OID source, destination figée, ascendance prouvée, lease explicite, objets manquants/divergence refusés | `push.rs`, `push_execute.rs`, `push_transport.rs`; refspec exact | 21 tests push, probes GM-98 A/B; E2E Release OID local/distal identique | — | Pass |
| Publication : remote/destination explicites, ref absente observée, lease vide, course de création concurrente refusée | observation `ls-remote` de la ref exacte, push `--force-with-lease=<ref>:`; pas d’upstream par défaut | tests push de course et publication; E2E Release sans upstream et opt-in upstream | course difficile à rendre déterministe en UI, test Rust dédié | Pass |
| Force-with-lease : action distincte, commits perdus listés, nom exact, vérification Rust, lease périmée refusée, aucun `+`/force brut | snapshot et token révalidés; lease liée à l’OID confirmé; destination gelée | tests push; E2E : lease obsolète refusée sans retry puis réécriture explicite sur ref exacte | — | Pass |
| Transport GM-98 : A/B, includes, `insteadOf`/`pushInsteadOf`, URLs multiples, hooks dans dépôt source, config mutée | `Config::read`, `Transport::capture/command`, hook relay; route figée et révalidée | tests Rust GM-98; sondes A/B et double rewrite Windows/WSL/Debian | pas de sandbox générale des processus de confiance | Pass avec frontière de confiance ci-dessous |
| Credentials/redirections/signature push/tags/sous-modules/secrets | protocoles et politiques validés; redirections désactivées; sorties masquées; aucune propagation implicite de tags/submodules | tests sécurité GM-98; Git 2.39.5 probes; UI DOM vérifié sans credentials | SSH/helpers/hooks restent des exécutables de confiance | Pass selon contrat |
| Configurations et fichiers temporaires, réseau partagé, verrous, slots libérés sur toutes sorties | RAII, créneau fetch/pull/push/recheck partagé, config Git privée et nettoyage Drop | tests de refus/concurrence et probes A/B; clippy/tests complets | aucune assertion de sandbox système | Pass |
| Push annulé avant/pendant transfert/hook, timeout et réception incertaine | résultat `remote_unknown`, vérification ultérieure de la destination confirmée; aucun retry de push | tests de cancellation, timeout, hook, erreur post-écriture; comparaisons `matches_source`, `matches_previous`, `different` | pas d’UI E2E dédiée à chaque fenêtre d’annulation | Pass (Rust) |
| Observations `matches_source/previous/different`, destination supprimée/déplacée et lecture indisponible | vérification distante read-only du snapshot de destination | tests GM-98 recheck; résultats/distants conservés séparés du tracking et upstream | observation ne prouve jamais l’auteur de la modification | Pass |
| Annulation avant lancement / dialog sans écriture, Ctrl+U/P, D4, publication, force lease, thèmes, secrets | `SyncActions.tsx`, listeners installés/retirés en `finally`, verrou des mutations et refresh partagé | E2E GM-99 : 14/14; GM-100 : 15/15 sur exe Tauri Release Windows | annulation UI de transfert/hook, focus/escape/restauration et listeners ont des tests ciblés, pas un E2E dédié complet | Pass partiel explicitement limité |
| Rafraîchissement refs/historique/ahead-behind/index/worktree; conservation draft/amend/filter/sélection/diff | mécanisme partagé existant, rafraîchissement après mutation, observation read-only sans invalidation du snapshot | tests frontend/Rust; dossier UX GM-99 | pas toutes les combinaisons de contenu d’éditeur couvertes dans l’E2E global | Pass ciblé |
| Non-régression fetch/remotes et clone 401 sous versions Git historiques | comportement GM-93/96 conservé | sondes GM-96/97/98; test clone 401 complet sur Git 2.39.5 avec attente compatible diagnostics libcurl | pas de réseau public/hébergeur réel | Pass |

## Parité et contrats visibles

Le contrat Rust refuse volontairement les choix implicites historiques de Kotlin : pas de `git pull` piloté par merge/rebase, pas d’auto-stash, pas de merge non-FF, pas de destination/remote de push deviné, pas de push tags, et pas de force brut. Pull n’intègre que l’OID exact obtenu par fetch, avec reconfirmation si le distant a changé; push distingue observation, validation, écriture et résultat local. Ces écarts sont décrits dans GM-96, GM-97 et GM-99 et suivent les décisions déjà validées.

### Contrôle positif de signature

Le driver `docs/gm100/e2e-global.mjs` crée une clé SSH Ed25519 éphémère avec `ssh-keygen` Windows (`OpenSSH_for_Windows_9.5p2`), un trousseau/allowed-signers temporaire, deux clones indépendants, un bare temporaire et `git-http-backend` sur HTTP loopback. `GIT_CONFIG_GLOBAL` vise un fichier dédié; `GIT_CONFIG_NOSYSTEM=1`; aucune clé, config, agent ou dépôt utilisateur n’est utilisé. Les repos de fixture ont `merge.verifySignatures=true` et le `gpg.ssh.allowedSignersFile` temporaire.

Git 2.51.0 reconnaît le commit via `git verify-commit --raw` avec statut 0 et `Good "git" signature`. L’application Release a confirmé le pull signé, et l’OID final du HEAD égale l’OID signé confirmé. Le distant est déplacé ensuite; le second écran montre D4 et la confirmation ne produit aucune seconde requête `upload-pack`. Un commit non signé est refusé avec HEAD local inchangé. Le scénario a terminé 15/15 contrôles GM-100. Les ressources temporaires sont retirées à la sortie du driver.

## Validation UI, tests et plateformes

- Windows, Git `2.51.0.windows.1`, Rust/Cargo `1.94.0`, Node `24.16`: `npm test` 67/67; `npm run build` passe; `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` et `cargo test` passent (296 tests réussis, aucun échec, un ignoré); `npm run tauri build` produit l’application Release, MSI (3.03 MiB) et NSIS (2.06 MiB). La modification automatique de `Cargo.toml` par le packager a été vérifiée et restaurée.
- Windows Release E2E: [driver GM-100](gm100/e2e-global.mjs), [journal](gm100/e2e-result.txt), captures dans `gm100/shots/`. Driver GM-99 réutilisé : 14/14. Couverture GM-100 additionnelle : 15/15, dont signature reconnue et policy, exactitude d’OID, D4 sans fetch supplémentaire, publication avec et sans upstream. Deux clones, bare et transport HTTP loopback contrôlé. Aucune opération sur réseau public.
- WSL Ubuntu : Git `2.43.0`, Rust `1.100.1`; sur archive propre du SHA `8c2e813e`, `cargo fmt --check`, Clippy offline strict et tests Rust (296 réussis, 0 échec, 1 ignoré) passent. `node`/`npm` absents dans la distribution WSL; les deux contrôles frontend requis y sont bloqués. Voir `gm100/wsl/env.txt` et `gm100/wsl/`.
- Docker Debian, image locale `rust:1.94-bookworm` préservée; Git effectivement appelé `2.39.5` pour 19,406 appels; Rust `1.94.1`. Suite Rust complète : 296 réussis, 0 échec, 1 ignoré. Probes GM-96, GM-97, GM-98 A/B et double rewrite réussies. Le test clone 401 est inclus dans la suite complète et passe. Journaux reproductibles sous `gm100/debian/`. Docker Desktop arrêté après le contrôle.
- `git diff --check 92a1dbe8..HEAD` a été exécuté après les commits de code, d’E2E et du rapport final; il passe sur le HEAD publié.
- Pas de validation macOS, SSH réel vers un hébergeur, ni dépôt/serveur hébergé réel.

## Sécurité et limites de confiance du transport

La configuration effective de push et la destination sont capturées puis réutilisées pour l’observation, la lease et l’écriture. Les URL multiples, routes/configurations dangereuses et politiques de signature push non supportées sont refusées. Sondes et tests montrent l’absence de double réécriture, la gestion des includes et la préservation des refs et du tracking quand les destinations divergent. Le contexte isolé protège contre une mutation tardive de la config Git qui redirigerait la commande; il **n’est pas un sandbox général**. Hooks, credential helpers, SSH, Git, exécutables externes, filesystem, DNS, proxy et serveur restent de confiance et peuvent agir avec les droits de l’utilisateur. Aucun contenu de secret n’est ajouté aux DTO, messages UI ou événements dans les contrôles réalisés.

## Code Review globale — une seule

Périmètre unique : `92a1dbe8..3e15319d` (code backend/frontend, tests, drivers E2E, scripts et configuration de US5.5). SHA examiné : `3e15319d9a1a826d9c41f2b0998118ac73735328`.

Finding significatif corrigé : `open_repository` empêchait de changer de dépôt pendant un push, mais pas pendant un pull. Cela pouvait laisser une intégration confirmée se terminer sur un dépôt devenu hors contexte UI. Correction : partager `no_repository_switch_running()` entre pull/push et refuser le changement de dépôt tant que le slot est tenu. Régression `repository_cannot_switch_while_pull_or_push_runs` vérifie refus pendant chaque opération et autorisation après libération. Commit `8c2e813ee0d2a69631c5102740d3e31ac92bf8e1`; test ciblé, Clippy strict et suite Rust Windows repassés. Un défaut mineur de confidentialité du driver (impression d’un chemin temporaire Windows) a aussi été corrigé : les journaux ne révèlent plus le nom de profil.

Aucun autre finding bloquant/significatif observé lors de cette revue unique. Les limitations E2E ci-dessus sont documentées plutôt que présentées comme des preuves UI. Les corrections ont reçu des vérifications ciblées; aucune seconde revue globale n’a été lancée.

## Ponytail Review globale — une seule

Revue unique sur le même SHA `3e15319d9a1a826d9c41f2b0998118ac73735328`, des frontières de `pull.rs`, `push.rs`, `push_execute.rs`, `push_transport.rs`, des DTO/IPC, `SyncActions.tsx`, des tests et drivers. Aucune simplification produit à faible risque ne justifie de fusionner les modules : snapshots, observation transport et exécution ont des frontières distinctes nécessaires aux confirmations et à l’isolement. Les couches de sûreté (destination figée, ascendance réelle, leases, sérialisation des mutations et masquage) sont conservées.

Simplifications retenues : GM-100 réutilise le driver GM-99 fiable pour ses 14 scénarios UI au lieu de les copier; les scénarios additionnels restent dans un driver dédié; les logs utilisent des chemins génériques; captures écrites vers un répertoire fourni et fixtures supprimées à la fin. Refus/report : refactorisation des modules backend, refonte des événements de progression ou rationalisation des contrôles imbriqués reportées car non nécessaires à l’acceptation et à risque de régression.

## Livrable, statut et point d’arrêt

- Une seule branche `feat/GM-84-branch-sync`; PR #13 vers `PierreOudin/GitMiro-rust:main`, maintenue Draft; aucun force-push ni merge.
- GM-99 : Done / Quality Gate Passed. GM-100 : In Progress / Quality Gate Not Started. GM-84 : In Progress / Quality Gate Not Started.
- Compteurs Notion : Code Review 1; Ponytail Review 1. Rapport final, SHA et preuves à joindre à GM-100 et GM-84 après publication.
- La validation WSL frontend reste le seul blocage local déclaré; le seuil requis pour In Review n’est donc pas atteint.
- Dernier SHA de code validé : `8c2e813ee0d2a69631c5102740d3e31ac92bf8e1`. **SHA proposé à la CI finale** : HEAD de la PR après publication du commit documentaire qui termine ce rapport; sa valeur exacte est consignée dans Notion, la description de la PR et le bilan de livraison. La CI finale n’est pas déclenchée. La prochaine validation humaine porte uniquement sur son autorisation.
