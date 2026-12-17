# GM-104 — suivi d'exécution

## État de référence

- Dépôt: `PierreOudin/GitMiro-rust`; branche `feat/GM-85-tag-management`; base `cafedc87d5391a011129542653c7bbbf980e16c2`.
- HEAD local et distant au démarrage: `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7`; working tree initial propre; dernier produit `a77398f6`.
- PR #14: ouverte en draft, base `main`, head alignée.
- Run PR existant #64: conclusion `skipped`, pas une validation CI.
- `GM-103`: Done / Quality Gate Passed. `GM-104`: In Progress / Quality Gate Not Started. `GM-85`: In Progress (conservé).
- PR #13/US5.5: jobs macOS annulés avant le runner sur le SHA `68c8e4342877a578e1a2570ab45ba076d3dc9f02`; aucun résultat macOS nouveau trouvé. Voir rapport.

## Checklist

- [x] Confirmer Git, branche, working tree, remote, PR #14 et Notion.
- [x] Mettre GM-103 à Done / Passed et GM-104 à In Progress / Not Started; conserver GM-85 In Progress.
- [x] Relire les rapports GM-98/99/100/101/102/103 et la matrice transaction GM-102.
- [x] Construire la matrice d'acceptation GM-85 et GM-101 à GM-104.
- [x] Auditer protections des tags locaux, données non UTF-8, OID/types, refs symboliques, replace refs, objets manquants, SHA-1/SHA-256 et partial clone.
- [x] Auditer transactions préparées: start/prepare/commit/abort, refs symboliques, concurrents, packed refs, hooks et libération des verrous.
- [x] Auditer politique signatures; signature SSH positive, signature GPG avec trousseau éphémère, clé manquante, objet isolé et politique changée.
- [x] Auditer checkout détaché, état dirty/index/worktree, hooks, `core.fsmonitor`, OID relu et fenêtre de course documentée.
- [x] Auditer publication: remote/destination figés, URL, refspec/lease, tags identiques/différents, résultats incertains, relecture et secrets.
- [x] Auditer non-régression push GM-98/GM-99, snapshots/tokens, refresh, fetch/pull et `--no-tags`.
- [x] Exécuter Git 2.39.5 dans Docker existant, confirmer le binaire et documenter le contexte `gdk-3.0.pc`, l'anomalie du wrapper et limites de version.
- [x] Code Review globale unique. SHA exact enregistré avant revue: `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7`; portée `cafedc87..c6ad0b7`.
- [x] Ponytail Review US5.6 unique, SHA `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7`.
- [x] Aucun finding produit bloquant/significatif; aucun changement produit requis. SHA produit final validé: `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7`.
- [x] Contrôles finaux Windows: frontend, Rust, build Tauri Release/MSI/NSIS. `git diff --check` local passe après nettoyage des six espaces finaux dans deux anciens journaux GM-102.
- [x] Contrôles WSL: fmt, clippy strict offline, suite Rust; version Git relevée.
- [x] Rejouer les sondes Git 2.39.5 sur le produit validé, SHA-1/SHA-256 files et tests sync.
- [x] Réexécuter E2E Release tags GM-103 (37), GM-99, GM-100, GM-94, GM-95 et branches GM-89; racine de fixtures neutre `D:\gm104-fixtures`.
- [x] Lire en lecture seule l'état macOS historique PR #13 / GM-84 / GM-100; aucune modification de ces tâches ni relance de CI.
- [x] Créer rapport `docs/gm104-tags-validation.md`, preuves et scripts reproductibles sous `docs/gm104/`.
- [x] Ajouter résultats, SHA et rapports dans Notion; GM-104 In Review / Quality Gate Not Started et GM-85 conservée In Progress.
- [x] Commits Conventional Commit avec `Refs: GM-104`; push normal effectué; PR #14 mise à jour en restant Draft.
- [x] Arrêter Docker Desktop après tous les contrôles.
- [x] Point d'arrêt avant CI finale: aucun Ready, CI finale, merge, auto-merge, clôture GM-104/GM-85 ou nouvelle Story.

## Résultats et preuves

| Catégorie | Contrôle | Statut | Version/environnement | SHA produit | Preuve / limite |
| --- | --- | --- | --- | --- | --- |
| Source | dépôt, branche, HEAD, arbre et upstream | Pass | Windows; Git 2.51 | `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7` | arbre initial propre; aucun changement produit |
| GitHub | PR #14 / base / draft / head | Pass | GitHub | même SHA | PR ouverte, draft, base `main` |
| CI | ancien run | Non-validation | GitHub Actions | même SHA | run #64 `skipped`; CI finale volontairement différée |
| Notion | GM-103, GM-104, GM-85 | Pass | Notion | n/a | GM-103 Done/Passed; GM-104 In Review/Not Started; GM-85 In Progress; SHAs/tests/revues enregistrés |
| Rust Windows | fmt, clippy strict, tests | Pass | Rust 1.94 / Windows | même SHA | 341 passed, 0 failed, 1 ignored |
| Frontend Windows | `npm test`, `npm run build` | Pass | Node 24.16, npm 11.13 | même SHA | 77 passed, 0 failed; build réussi |
| Packaging Windows | Tauri release/MSI/NSIS | Pass | Windows | même SHA | exe, MSI 3.15 MiB, NSIS 2.14 MiB |
| Rust WSL | fmt, clippy offline strict, tests | Pass | Ubuntu, Git 2.43.0, Rust 1.100.1 | même SHA | 342 passed, 0 failed, 1 ignored; preuves `wsl/`; pas de Node/npm Linux installé |
| Docker Git 2.39.5 | Cargo tests et sondes GM-101/102/96/97/98 | Pass avec anomalie wrapper | Debian `rust:1.94-bookworm`; Git 2.39.5, 23,919 invocations | même SHA | Rust 342/0/1; transaction SHA-1/SHA-256 files, tags/sync/push probes réussis; `symref-verify` non supporté; script a terminé non-zéro après artefacts avec `/run.sh: line 52: calls.txt: command not found` |
| GPG | tag GPG éphémère et vérification | Pass | WSL Git 2.43 | même SHA | sonde `wsl/probe-tags-gpg.txt`, `GM101_ENABLE_GPG=1`, trousseau sous répertoire temporaire supprimé par trap |
| E2E GM-103 | tags UI/local/checkout/publication | Pass | Windows Tauri Release/WebView2 | même SHA | 37/37; refs/OID exacts, SSH signature bytes, collisions, Cancel/Escape, DOM sans credentials |
| E2E synchronisation | GM-99, GM-100, GM-94, GM-95, GM-89 | Pass | Windows Tauri Release/WebView2 | même SHA | 14/14, 15/15, 65/65, 62/62, 83/83; preuves `evidence/`, racine neutre |
| Code Review | globale une fois | Pass, 0 finding significatif | `cafedc87..c6ad0b7` | SHA revu immutable `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7` | aucun correctif produit; wrapper Docker documenté |
| Ponytail Review | US5.6 une fois | Pass, simplifications à faible risque documentées | SHA `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7` | même SHA | modules de responsabilités distinctes conservés |
| MacOS US5.5 | CI PR #13 / GM-84 / GM-100 | Dépendance restante | SHA historique `68c8e4342877a578e1a2570ab45ba076d3dc9f02` | n/a | macOS annulé avant runner; la CI future PR #14 ne prouvera que le nouveau SHA |

## Journal

### Démarrage

- Confirmé branche et SHA attendus, arbre propre, remote `origin` et PR #14 draft. `GM-103` passée Done/Passed; `GM-104` passée In Progress/Not Started. `GM-85` laissée In Progress.
- Caveman était disponible et activé en mode `lite`.
- SHA Code Review exact ajouté ici avant l'examen du diff. Une seule revue globale est faite sur ce SHA; aucune revue après correction n'est lancée.

### Contrôles et revue

- Suite Windows: npm 77/77, build frontend, fmt, clippy strict, Rust 341/0/1, build Tauri Release avec MSI/NSIS.
- WSL: Git 2.43.0; Rust fmt, clippy strict offline et tests 342/0/1.
- Docker Desktop démarré à la demande explicite. Le contexte ancien qui échouait manquait `gdk-3.0.pc`; scripts GM-100 montrent les dépendances system nécessaires. Le conteneur Debian éphémère a exécuté Git 2.39.5 et produit tests/sondes; anomalie post-run exacte conservée dans le rapport. Le probe ref-types note `symref-verify` inconnu; prepared transaction passe en SHA-1/SHA-256 files.
- Sondes tags GM-101 rejouées avec clés SSH et GPG éphémères en WSL. Aucun magasin, agent ou trousseau personnel utilisé.
- E2E sur l'exécutable Release final: GM-103 37/37; GM-99 14/14; GM-100 15/15 additionnels; GM-94 65/65; GM-95 62/62; GM-89 83/83. `TEMP`/`TMP` sont `D:\gm104-fixtures`, et les preuves conservées ne contiennent pas le nom de profil.
- Code Review unique: 0 finding bloquant/significatif. Ponytail Review unique: pas de simplification produit à faible risque sans effacer des frontières de sécurité; réutilisation des drivers/helpers existants conservée.
- Aucun finding n'a nécessité de correction produit. Six espaces finaux nettoyés uniquement dans deux anciens journaux de preuve, pour rendre le futur diff-check propre.
- Tous les contrôles locaux exécutés; GM-104 est candidate à `In Review / Quality Gate Not Started`. L'anomalie post-contrôles du wrapper Docker reste explicitement au rapport; PR et CI finale restent à l'état demandé.

### SHA / livraison

- SHA produit validé: `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7`.
- SHA revu Code Review: `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7` (immuable; plage `cafedc87..c6ad0b7`).
- SHA revu Ponytail: `c6ad0b7f07a541ef6f21ebe03ab3e99cb8b529c7`.
- Commits documentaires déjà poussés: `47d2a59a` (rapport/preuves) et `ef6855a6d9ce6a4b8f2b79aa44b764744c7c7fe9` (nettoyage whitespace et dédoublonnage des logs). SHA exact du HEAD candidat après le dernier commit de checklist: consigné dans Notion et description PR #14 après push.
- Anomalie du wrapper Docker est post-contrôles et explicitement décrite; aucun test individuel requis n'a échoué. L'autorisation CI finale n'est pas demandée et aucun workflow final n'est déclenché.
