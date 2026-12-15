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

`git for-each-ref` énumère les noms et cibles symboliques triés par `refname`; le backend lit l’OID stocké d’une ref directe avec `rev-parse --verify --end-of-options <ref>`. Cela permet d’afficher un OID promisor absent sans demander le type d’objet à l’itérateur. `cat-file` résout ensuite chaque objet avec une limite de 32 objets imbriqués; un objet promisor absent reste non résolu. Le DTO expose `ref_object_id` séparément de `tag_object_id`, `target_object_id` et `commit_id`; tree/blob ne sont jamais présentés comme commits. Les tags légers n’ont pas de métadonnées d’annotation propres. Tagger et date sont lus dans l’objet tag, sans les confondre avec l’auteur/date du commit.

Les noms non UTF-8 ont `name/refname = null`, `mutable = false` et une raison d’indisponibilité; leur objet reste résolu quand son OID est lisible. Les messages invalides UTF-8 restent affichables avec remplacement Unicode et `message_has_invalid_utf8 = true`; les octets bruts ne sont pas exposés dans ce premier contrat. SHA-1 et SHA-256 sont validés selon `rev-parse --show-object-format` (40/64 chiffres hex). Les refs sont listées sans demander `objecttype`, puis chaque type est résolu via `cat-file` : cela permet de retourner les refs vers objets absents avec une raison, ainsi que les refs symboliques, chaînes mal formées et tags trop imbriqués. Toutes les commandes du module fixent `GIT_NO_LAZY_FETCH=1`, afin qu’un objet promisor absent reste absent et ne déclenche pas de fetch implicite.

`signature_present` indique seulement un bloc armor PGP/SSH complet dans l’objet tag, et le parseur enlève ce bloc du `message`. Aucune vérification cryptographique, confiance du signataire, agent ou programme de vérification n’est déclenché par la lecture. Un faux marqueur isolé n’est pas reconnu. Un bloc armor forgé complet peut néanmoins être présent : l’UI doit le présenter comme « bloc détecté », jamais « signature valide ».

## Création et signature

La création exige un nom accepté par `git check-ref-format`, compatibilité Windows (séparateurs/caractères réservés, périphériques, `.lock`, point/espace final), absence de collision exacte/de casse/de namespace, OID complet existant et objet `commit`. Une demande de signature ou message sur un tag léger est explicitement refusée. Le commit cible reste l’OID exact fourni, indépendant de HEAD. Une collision n’écrase jamais un tag.

La politique résolue par Git inclut les scopes et fichiers inclus : `tag.gpgSign=true` interdit le léger et exige `sign=true`; `tag.forceSignAnnotated=true` exige `sign=true` pour annoté mais laisse le léger possible. Quand un choix signé est demandé, Git prépare l’objet dans un dépôt bare temporaire isolé. Ce dépôt voit les objets locaux en lecture via `objects/info/alternates`; le backend copie les réglages effectifs `user.name`, `user.email`, `user.signingkey`, `gpg.format`, `gpg.program`, `gpg.ssh.program` et `gpg.ssh.defaultKeyCommand`. La commande est explicitement `git tag --sign`, même pour `tag.forceSignAnnotated` seul. Le nom intégré à l’objet reste le nom définitif. Le backend valide l’OID de commit, l’objet tag et la signature ajoutée après les octets du message fourni, puis copie l’objet tag byte-for-byte vers le dépôt réel et installe sa ref par CAS. L’objet signé n’est jamais réécrit.

L’armure détectée reste une preuve de présence, pas une validation cryptographique ni une preuve de confiance. Pour la création, un bloc d’armure fourni dans le message ne satisfait pas la vérification d’ajout : Git 2.43 peut retourner le code 0 après échec du signer; l’objet préparé est donc refusé si son bloc n’est pas ajouté après le message exact. Le programme Git de signature configuré demeure une frontière de confiance : un programme malveillant peut produire une armure arbitraire ou mentir sur la signature. GitMiro ne vérifie pas automatiquement la signature, n’invente aucun signer et ne lit aucune clé. Les erreurs ne renvoient pas les sorties brutes du signer. La politique et les réglages de signature sont relus avant installation; une modification externe simultanée après cette relecture reste hors du verrou de l’application.

Les objets annotés, signés ou non, sont préparés sans ref finale. La création légère utilise aussi `git update-ref --no-deref <ref> <commit> <zero-oid>`; les tags annotés utilisent la même installation atomique avec l’OID direct de l’objet tag. Cela conserve les hooks `reference-transaction` du dépôt réel. Une ref directe créée entre les vérifications fait échouer le CAS. `--no-deref` empêche d’écrire au travers d’une symbolic ref vers une branche.

## Suppression et concurrence

La suppression confirme le snapshot puis appelle `git update-ref --no-deref -d <ref> <expected-ref-oid>`, jamais l’OID pelé. Les refnames symboliques sont recontrôlés juste avant mutation. Limite Git vérifiée : Git 2.43 et 2.51 suppriment une symbolic ref avec cette commande si l’OID attendu est l’OID de sa cible; l’OID CAS n’est donc pas une comparaison atomique du type direct/symbolique. Pour la création zéro-OID, les deux versions refusent une symbolic ref vers une cible existante, mais remplacent une symbolic ref pendante par une ref directe. `for-each-ref` n’énumère pas toujours les refs pendantes. `--no-deref` limite la mutation au nom tag exact et n’écrit jamais au travers vers la branche cible; il ne préserve toutefois pas le type de ref en cas de remplacement concurrent. Git 2.51 accepte `symref-verify` en transaction, mais rejette une seconde opération sur le même refname (`multiple updates for ref`), donc ce contrôle ne peut pas être combiné atomiquement avec l’update/delete direct. Git 2.43 ne reconnaît pas `symref-verify`. Le code détecte et refuse les symrefs observées avant la mutation et a supprimé tout effacement correctif après erreur; il reste une fenêtre interprocessus non maîtrisée. Il est donc impossible de garantir la protection demandée contre le remplacement concurrent du type avec ces primitives, et GM-102 ne peut pas être clôturé tant qu’une solution sûre compatible avec Git 2.39.5 n’est pas choisie.

L’index, HEAD, worktree, branches, refs distantes, configuration et remotes ne sont pas modifiés par les commandes locales. Les références `replace` sont désactivées pendant lecture et validation (`GIT_NO_REPLACE_OBJECTS=1`). `GIT_NO_LAZY_FETCH=1` reste posé sur toutes les commandes du module pour que les objets promisor absents restent absents.

Les cinq commandes passent par le contrôle du dépôt ouvert existant. Les mutations prennent `AppState.mutation`, refusent pull/push actifs et vérifient également fetch actif; les lectures restent permises. Elles ne conservent pas de verrou entre préparation et confirmation. Une synchronisation démarrée dans la course prend le même verrou avant d’inspecter son contexte.

## Résultats / limites de ce premier contrat

- Corrections GM-102 : préparation isolée avant publication locale; signe requis forcé explicitement; armure du message seule refusée; politique de signature et paramètres signataire liés au snapshot; no-deref sur création/suppression; replace refs désactivées; symref exact contrôlé avant mutation; aucun effacement correctif après publication; objet promisor absent conservé absent durant la liste.
- Git probes : `docs/gm102/probe-ref-types.sh`, Windows Git 2.51 et WSL Git 2.43. Les journaux démontrent que le CAS direct refuse une ref directe déjà présente, que `--no-deref` ne touche pas la branche cible, que la suppression peut retirer une symbolic ref en cas d’OID cible identique et que la création peut remplacer une symbolic ref pendante. Git 2.51 accepte `symref-verify`, mais une transaction `symref-verify` + suppression du même refname échoue parce qu’il refuse plusieurs opérations sur ce refname; Git 2.43 ne reconnaît pas cette opération. Docker/Git 2.39.5 n’est pas disponible dans cette session : le daemon `dockerDesktopLinuxEngine` est absent; les anciennes sondes GM-101 restent acquises, mais le nouveau chemin Rust n’a pas été exécuté sous 2.39.5.
- Validation GM-102 révisée sur le code final : Windows `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, tags ciblés 20 réussis et suite `cargo test` 315 réussis + 1 ignoré; WSL `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, tags ciblés 20 réussis et suite `cargo test` 316 réussis + 1 ignoré. `git diff --check` passe. Les tests restent sur des dépôts éphémères.
- Docker `rust:1.94-bookworm` : les sondes GM-101 et Git 2.39.5 déjà acquises; la suite Rust historique n’avait pas compilé, dépendance système GDK `gdk-3.0.pc` absente. Aucun paquet installé. Le daemon Docker actuel est arrêté; revalidation Linux 2.39.5 reportée à GM-104 si l’environnement est rétabli.
- Les mutations sont `Result<_, String>` cohérents avec les commandes Tauri existantes; les erreurs distinguent validation, snapshot périmé, collision, politique, refus Git/signataire et état observé après erreur, mais ne constituent pas encore une enum IPC stable par cas.
- Signature présente n’est pas signature vérifiée ou fiable. GPG isolé est couvert par la sonde GM-101; le test Rust local signe via SSH seulement si `ssh-keygen` est disponible.
- Les messages non UTF-8 sont explicitement marqués mais affichés avec remplacement; un transfert octet/base64 attend un besoin UI GM-103.
- Les sondes du type direct/symref ne peuvent pas rendre le contrôle de type atomique avec les primitives Git CLI testées. Refuser les situations symboliques observées; documenter la fenêtre externe résiduelle. Aucun test de mutation ne concerne un dépôt utilisateur.
- **Blocage de clôture GM-102** : la garantie obligatoire « ne jamais remplacer/supprimer une symbolic ref introduite entre vérification et mutation » n’est pas satisfaite. Une preuve CAS sur OID ne prouve pas le type direct; Git 2.51 remplace aussi les symbolic refs pendantes lors de création. Le changement actuel refuse les symrefs observées, mais une mutation externe dans la fenêtre peut être touchée au refname tag exact. Conserver `In Review / Quality Gate Not Started`; ne pas engager GM-103 avant résolution de cette garantie.
- WSL Git est 2.43.0. Validation macOS US5.5 reste extérieure à GM-102; GM-84/GM-100 ne sont pas modifiés.

## Suite GM-103

Réutiliser les DTO et commandes ci-dessus. Afficher `commit_id`/navigation seulement quand présent; distinguer `signature_present` d’une vérification; désactiver les actions sur nom/ref/OID non représentables, cible non résolue ou tag tree/blob selon le besoin UI. Une confirmation de suppression doit envoyer exactement `preparation` et `confirmation.token`. La publication distante doit être une opération séparée portant sur un seul tag explicitement choisi; aucun checkout n’est inclus ici.

## Reprise GM-102 — transaction préparée (2026-12-15)

Une sonde interactive binaire reproductible est ajoutée dans `docs/gm102/probe-prepared-ref-transaction.py`. Le mode binaire est nécessaire sous Windows : le premier essai en mode texte Python a envoyé des retours de ligne traduits et Git a interprété `start` comme une commande invalide; ce résultat ne caractérisait pas le protocole Git. La sonde lit stdout et stderr en parallèle, garde le processus vivant pendant la vérification, et utilise des délais bornés pour ses attentes.

Sous Windows Git 2.51.0 et WSL Git 2.43.0, les sous-scénarios présents dans la sonde réussissent : transaction démarrée, `option no-deref` acceptée, `prepare: ok`, deuxième `git update-ref` bloqué par le verrou, `abort: ok`, ref toujours absente, puis création réussie après abandon (verrou libéré). Journaux : `docs/gm102/prepared-transaction-windows-git-2.51.txt` et `docs/gm102/prepared-transaction-wsl-git-2.43.txt`.

Le protocole est intégré dans un helper ciblé de `tags.rs` pour l’installation des trois types de tags locaux et leur suppression. Il garde le premier Git vivant entre `prepare` et `commit`/`abort`, draine stdout/stderr séparément, borne les attentes à 30 s, ne commit jamais si la vérification sous verrou échoue et n’efface aucun lockfile. Après résultat incertain, les appels vérifient l’état effectif et ne tentent aucun nettoyage correctif. Les vérifications de suppression comparent l’OID direct, jamais l’OID pelé.

La sonde interactive complète les scénarios de verrouillage de création : sous Windows 2.51 et WSL 2.43, `symbolic-ref` comme `update-ref` échouent pendant `prepare`, abort conserve l’absence et libère effectivement le verrou. Les tests de format SHA-1 et SHA-256 passent sur les deux versions. Git 2.51.0 accepte reftable et le scénario passe aussi sur ce backend; Git 2.43.0 ne reconnaît pas `git init --ref-format=reftable`, donc le backend n’est pas disponible sur cette version. Docker/Git 2.39.5 reste indisponible.

Les tests Rust couvrent les symrefs valides et pendantes, les cibles/branches préservées, le refus d’un hook `reference-transaction`, l’échec de vérification et la libération des verrous, le CAS, les refs packed, SHA-256, la création légère/annotée/signée, la suppression par OID direct et la publication d’un tag choisi. Les clients Git concurrents et le reftable sont couverts par les sondes dédiées. Le timeout backend est borné par phase; aucun test de délai artificiel n’est ajouté, car une erreur de vérification déterministe exerce le chemin d’abandon sans ralentir la suite.

La sonde ne prétend pas protéger un processus qui réécrit directement les fichiers internes sans respecter les verrous, ni des namespaces externes non verrouillés. Les collisions de casse/namespace restent vérifiées par les contrôles de nom Windows et Git; leur comportement physique dépend du backend et du système de fichiers.

GM-103 a été engagé après la preuve que Git conserve les verrous préparés. Sa page Notion suit séparément son état.

## Validation finale GM-102 — 2026-12-15

- Windows Git 2.51.0 : probe prepared refs files SHA-1/SHA-256 et reftable SHA-1 réussis; aucune tentative concurrente `symbolic-ref` ou `update-ref` n’a passé le verrou.
- WSL Git 2.43.0 : probe files SHA-1/SHA-256 réussi; reftable non disponible car l’option `git init --ref-format` n’existe pas dans cette version.
- Windows : `cargo fmt --check`, Clippy strict, suite Rust 319 réussis + 1 ignoré; les 25 tests Tags repassés après ajout du cas packed-ref.
- WSL : `cargo fmt --check`, Clippy strict, suite Rust 320 réussis + 1 ignoré; le cas packed-ref est inclus.
- Frontend : 67 tests et `npm run build` réussis. `git diff --check` réussi.
- Docker/Git 2.39.5 non vérifiable, daemon Docker Desktop arrêté. Conformément à l’exception GM-102, ce contrôle reste reporté à GM-104; aucun succès 2.39.5 n’est déclaré.
- Limite de confiance : la garantie observée concerne les clients Git qui respectent les verrous du dépôt; elle ne couvre pas l’écriture directe des fichiers internes. Reftable n’est pas offert par Git 2.43. Les collisions namespace/casse restent soumises aux validations Git/Windows et au backend actif.
