# GM-102 — Backend Rust des tags locaux

## État et portée

GM-102 ajoute des commandes backend locales dans `src-tauri/src/tags.rs`, DTO snake_case et fixtures éphémères dans `tags_tests.rs`. Aucun écran React, checkout ni transport de tag distant n’est ajouté. La navigation reste fondée sur `commit_id` uniquement lorsqu’un tag se résout réellement vers un commit.

## Contrats IPC

| Commande | Arguments | Résultat |
| --- | --- | --- |
| `list_tags` | `path` | `Tags { tags, token }` |
| `prepare_tag_creation` | `path`, `request` (`name`, `commit_id`, `mode`, `message`, `sign`) | `CreatePreparation` lié au dépôt, au refname, au commit, au mode, au choix/politique de signature, à l’état des refs et au contenu de la requête via empreinte |
| `create_tag_confirmed` | `path`, `request`, `preparation` | Résultat uniquement après relecture de la ref et de l’objet réellement créé |
| `prepare_tag_deletion` | `path`, `refname` | `DeletePreparation` avec OID direct de ref, mode, cible et commit éventuel |
| `delete_tag_confirmed` | `path`, `preparation`, `confirmation` | Succès seulement si le CAS Git supprime la ref préparée et si sa disparition est relue |

Les jetons sont des empreintes Git calculées sans écrire d’objet. Ils sont liés au chemin racine, au `git-dir` du dépôt et au snapshot tag ; ils ne sont pas un magasin de confirmation à usage unique côté serveur. Un rejeu de création rencontre la collision, et un rejeu de suppression rencontre la ref absente. La commande de confirmation ne conserve aucun verrou pendant l’attente UI.

## Modèle de lecture

`git for-each-ref` fournit les refs triées par `refname`, OID direct, type et cible symbolique. Chaque objet est résolu via `cat-file` avec limite de 32 objets imbriqués. Le DTO expose `ref_object_id` séparément de `tag_object_id`, `target_object_id` et `commit_id`; tree/blob ne sont jamais présentés comme commits. Les tags légers n’ont pas de métadonnées d’annotation propres. Tagger et date sont lus dans l’objet tag, sans les confondre avec l’auteur/date du commit.

Les noms non UTF-8 ont `name/refname = null`, `mutable = false` et une raison d’indisponibilité; leur objet reste résolu quand son OID est lisible. Les messages invalides UTF-8 restent affichables avec remplacement Unicode et `message_has_invalid_utf8 = true`; les octets bruts ne sont pas exposés dans ce premier contrat. SHA-1 et SHA-256 sont validés selon `rev-parse --show-object-format` (40/64 chiffres hex). Les refs sont listées sans demander `objecttype`, puis chaque type est résolu via `cat-file` : cela permet de retourner les refs vers objets absents avec une raison, ainsi que les refs symboliques, chaînes mal formées et tags trop imbriqués. Toutes les commandes du module fixent `GIT_NO_LAZY_FETCH=1`, afin qu’un objet promisor absent reste absent et ne déclenche pas de fetch implicite.

`signature_present` indique seulement un bloc armor PGP/SSH complet dans l’objet tag, et le parseur enlève ce bloc du `message`. Aucune vérification cryptographique, confiance du signataire, agent ou programme de vérification n’est déclenché par la lecture. Un faux marqueur isolé n’est pas reconnu. Un bloc armor forgé complet peut néanmoins être présent : l’UI doit le présenter comme « bloc détecté », jamais « signature valide ».

## Création et signature

La création exige un nom accepté par `git check-ref-format`, compatibilité Windows (séparateurs/caractères réservés, périphériques, `.lock`, point/espace final), absence de collision exacte/de casse/de namespace, OID complet existant et objet `commit`. Une demande de signature ou message sur un tag léger est explicitement refusée. Le commit cible reste l’OID exact fourni, indépendant de HEAD. Une collision n’écrase jamais un tag.

La politique résolue par Git inclut les scopes et fichiers inclus : `tag.gpgSign=true` interdit le léger et exige `sign=true`; `tag.forceSignAnnotated=true` exige `sign=true` pour annoté mais laisse le léger possible. Si la signature est demandée/requise, le CLI reçoit `git tag --sign` explicitement et conserve `gpg.format`, `gpg.program`, `user.signingkey` et la configuration habituelle. Le backend relit la politique et l’objet produits. Si Git 2.43 écrit une ref annotée non signée malgré un code retour 0, le backend tente une suppression CAS de cette ref et relit son état. Un échec ne prétend jamais qu’un rollback a réussi.

La branche légère utilise `git update-ref <ref> <commit> <zero-oid>` pour refuser une course. Le tag annoté utilise le CLI sans `--force`, puis vérifie la ref et la cible directe exacte. Les hooks et programmes de signature configurés restent exécutables selon la frontière de confiance générale du CLI Git du dépôt ouvert; aucune nouvelle infrastructure de clés/secrets n’est créée. Les sorties de programme de signature ne sont pas renvoyées dans l’erreur IPC.

## Suppression et concurrence

La préparation refuse les namespaces externes, refs symboliques ou tags non résolus. La confirmation compare le snapshot et supprime avec `git update-ref --no-deref -d <ref> <expected-ref-oid>`, jamais avec l’OID pelé. Toute ref déplacée entraîne un refus atomique. L’index, HEAD, worktree, branches, refs distantes, configuration et remotes ne sont pas modifiés par ces commandes.

Les cinq commandes passent par le contrôle du dépôt ouvert existant. Les mutations prennent `AppState.mutation`, refusent pull/push actifs et vérifient également fetch actif; les lectures restent permises. Elles ne conservent pas de verrou entre préparation et confirmation. Une synchronisation démarrée dans la course prend le même verrou avant d’inspecter son contexte.

## Résultats / limites de ce premier contrat

- Validation locale finale : Windows `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` — 309 réussis, 0 échec, 1 ignoré; après la dernière retouche de suppression, `cargo test tags::tests -- --nocapture` — 14 réussis. WSL Git 2.43.0, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` — 310 réussis, 0 échec, 1 ignoré. Le test supplémentaire Linux vérifie l’arrêt de tout le groupe de processus clone.
- Docker `rust:1.94-bookworm` : `git --version` a confirmé 2.39.5 et la sonde GM-101 complète passe (SSH/GPG éphémères, SHA-1/SHA-256, CAS, concurrence et transport fixture). `cargo test` n’a pas compilé : dépendance système GDK `gdk-3.0.pc` absente; aucun paquet installé. Docker Desktop a été arrêté après ces essais.
- Les mutations sont `Result<_, String>` cohérents avec les commandes Tauri existantes; les erreurs distinguent validation, snapshot périmé, collision, politique, refus Git/signataire et état observé après erreur, mais ne constituent pas encore une enum IPC stable par cas.
- Signature présente n’est pas signature vérifiée ou fiable. GPG isolé est couvert par la sonde GM-101; le test Rust local signe via SSH seulement si `ssh-keygen` est disponible.
- Les messages non UTF-8 sont explicitement marqués mais affichés avec remplacement; un transfert octet/base64 attend un besoin UI GM-103.
- La lecture d’objets manquants/corrompus, symrefs inhabituelles, hooks de suppression refusant et toutes les courses multiprocessus ne sont pas toutes couvertes par les fixtures Rust GM-102; aucune mutation ne concerne un dépôt utilisateur.
- WSL Git est 2.43.0. Validation macOS US5.5 reste extérieure à GM-102; GM-84/GM-100 ne sont pas modifiés.

## Suite GM-103

Réutiliser les DTO et commandes ci-dessus. Afficher `commit_id`/navigation seulement quand présent; distinguer `signature_present` d’une vérification; désactiver les actions sur nom/ref/OID non représentables, cible non résolue ou tag tree/blob selon le besoin UI. Une confirmation de suppression doit envoyer exactement `preparation` et `confirmation.token`. La publication distante doit être une opération séparée portant sur un seul tag explicitement choisi; aucun checkout n’est inclus ici.
