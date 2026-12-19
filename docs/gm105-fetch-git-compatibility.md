# GM-105 — Fetch/Pull avec Git 2.48–2.49 et tests de chemins non UTF-8 sur macOS

État : correction produit et adaptation des fixtures livrées sur la branche `fix/GM-105-fetch-git-compatibility`, base
`main@b05b4df702f87e685cc14431b3a0cb8e25ff93bd`. Validation macOS native **non exécutée** (hors périmètre de cette
intervention) : voir « Limites » et la checklist en fin de document.

- Correction fetch/pull : `e71b8833` (`fix(fetch): never create or move remote HEAD on Git 2.48-2.49`).
- Fixtures non UTF-8 : `c5530b2f` (`test: skip non-UTF-8 fixtures only where the file system refuses them`).
- SHA produit testé : `c5530b2f` (les commits documentaires suivants ne changent aucun fichier exécutable).

## 1. Diagnostic

### Origine

GM-105 a relevé 6 tests en échec sur macOS arm64 avec Apple Git 2.49.0 (dérogation GM-104), identiques sur `cafedc87`
et `8c9f711f`. Deux familles :

1. 4 tests fetch/pull : une ref `refs/remotes/<nom>/HEAD` en plus dans les changements rapportés.
2. 2 tests non UTF-8 : `Os { code: 92, "Illegal byte sequence" }` à l'écriture de la fixture.

### Référence amont (vérifiée)

- Commit Git `c834d1a7cef9b29d440af9369d253dab902238cb`, « fetch: only respect followRemoteHEAD with configured
  refspecs » (Jeff King, 2025-03-18). Fichiers : `builtin/fetch.c`, `Documentation/config/remote.adoc`,
  `t/t5505-remote.sh`, `t/t5510-fetch.sh`. Le message explique que `followRemoteHEAD` s'appliquait à presque tout
  fetch, y compris `git fetch origin refs/heads/foo:refs/remotes/origin/foo`, et le limite aux fetch qui utilisent les
  refspecs configurées.
- Comparaison GitHub (`compare/<tag>...c834d1a7`) : absent de v2.48.0, v2.48.1, v2.48.2, v2.49.0, v2.49.1 ; contenu
  dans v2.50.0, v2.50.1, v2.50.2.
- Documentation `remote.<name>.followRemoteHEAD` :
  - [2.48.0](https://git-scm.com/docs/git-config/2.48.0) et [2.49.0](https://git-scm.com/docs/git-config/2.49.0) :
    « How git-fetch should handle updates to remotes/&lt;name&gt;/HEAD. The default value is "create" […] Finally,
    setting it to "never" will never change or create the local reference. »
  - [2.50.0](https://git-scm.com/docs/git-config/2.50.0) ajoute seulement : « […] remotes/&lt;name&gt;/HEAD **when
    fetching using the configured refspecs of a remote**. »

### Pourquoi GitMiro est touché

`fetch_one` (`src-tauri/src/fetch.rs`) passe les refspecs vérifiées **en ligne de commande**, avec `--refmap=`, pour que
la configuration ne puisse pas élargir ce que Git écrit. Avec Git 2.48 et 2.49, cela suffit à déclencher
`followRemoteHEAD` (défaut `create`) : le premier fetch d'un remote ajouté sans fetch (`git remote add`, ou l'ajout par
GitMiro) crée `refs/remotes/<nom>/HEAD`, et `always` le déplace. Cette ref sort des refspecs vérifiées, ce qui contredit
le contrat écrit en tête de `fetch.rs`. Le pull (GM-97) passe par `fetch_one` : même effet.

Le défaut ne vient pas de macOS : il se reproduit sur Linux avec Git 2.48.2, 2.49.0 et 2.49.1 (section 3).

## 2. Environnement et provenance

- Docker Desktop 29.9.2 (démarré pour cette intervention, arrêté à la fin). Image temporaire `gm105-git`
  ([Dockerfile](gm105/Dockerfile)) basée sur `rust:1.94-bookworm` (déjà présente localement) : Git 2.39.5 de Debian 12
  (`/usr/bin/git`) et Git 2.48.2, 2.49.0, 2.49.1, 2.50.2 compilés dans `/opt/git-<version>`
  ([build-git.sh](gm105/build-git.sh), exécuté pendant `docker build`, donc figé dans l'image).
- Provenance des sources ([git-provenance.txt](gm105/results/git-provenance.txt)) : tarballs kernel.org, SHA-256
  enregistrés, signature `.tar.sign` vérifiée (`GOODSIG`/`VALIDSIG`) par la sous-clé
  `E1F036B1FEE7221FC778ECEFB0B5E88696AFE6CB` de Junio C Hamano (clé primaire
  `96E07AF25771955980DAD10020D04E5A713660A7`, récupérée sur keyserver.ubuntu.com).
- Contrôle croisé ([github-tag-signatures.txt](gm105/results/github-tag-signatures.txt)) : les tags signés v2.48.2,
  v2.49.0, v2.49.1, v2.50.2 de `git/git` sont `verified=true` sur GitHub et signés par la même sous-clé.
- Isolation : dépôts temporaires dans le conteneur, utilisateur non privilégié `tester`, `HOME` vide,
  `GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null` pour les sondes, aucun identifiant, `--network none` pour les
  sondes (le réseau n'a servi qu'à `docker build` et au téléchargement des crates).
- Scripts immuables pendant l'exécution : `docs/gm105` est monté en lecture seule et jamais exécuté en place ; chaque
  conteneur copie le script dans `/tmp` (lecture seule), enregistre son SHA-256, puis l'exécute. Les SHA-256 enregistrés
  ([probes-scripts.sha256](gm105/results/probes-scripts.sha256)) sont ceux des fichiers versionnés.
- Sources Rust testées : `git archive` de `b05b4df7` (avant) et `c5530b2f` (après), montées en lecture seule ; SHA-256
  dans [source-archives.sha256](gm105/results/source-archives.sha256) et `inputs.txt` de chaque série.
- Un wrapper `git` en tête du `PATH` enregistre la version de chaque processus Git lancé par les tests :
  `git-calls-<version>.txt` (environ 22 870 appels par série, une seule version à chaque fois).

## 3. Reproduction Git (sondes)

[probe-follow-remote-head.sh](gm105/probe-follow-remote-head.sh) exécute la ligne de commande exacte de `fetch_one`
(réglages `-c` de `git_command` et des tests, `--atomic --refmap= --upload-pack=git-upload-pack
--no-recurse-submodules --no-tags --no-prune-tags --no-auto-maintenance --no-write-commit-graph --no-prune -- <nom>
<refspecs>`, `LC_ALL=C`, `GIT_ALLOW_PROTOCOL`), avant correction (`fix=0`) et avec la correction (`fix=1`). Il compare
`refs/remotes` (OID et cible symbolique) avant et après chaque opération. Résultats bruts :
`gm105/results/probe-<version>.txt` (espaces de fin de ligne supprimés pour `git diff --check`) ; tableau complet :
[summary.md](gm105/results/summary.md).

Extrait (effet sur `refs/remotes/<nom>/HEAD` ; « - » : inchangé) :

| Sonde | 2.39.5 | 2.48.2 | 2.49.0 | 2.49.1 | 2.50.2 |
|---|---|---|---|---|---|
| origin/HEAD absent, followRemoteHEAD absent/create/warn/always, `fix=0` | - | créé → main | créé → main | créé → main | - |
| idem, `fix=1` | - | - | - | - | - |
| origin/HEAD absent, `never` configuré | - | - | - | - | - |
| origin/HEAD présent, même cible que le remote, toutes valeurs | - | - | - | - | - |
| origin/HEAD → keep, remote → main, `always`, `fix=0` | - | déplacé keep → main | déplacé | déplacé | - |
| idem, `warn`, `fix=0` | - | - (hint affiché) | - (hint) | - (hint) | - |
| idem, toutes valeurs, `fix=1` | - | - | - | - | - |
| refspec configurée seule `+refs/heads/main:…`, `fix=0` | - | créé | créé | créé | - |
| refspec configurée seule `+refs/heads/keep:…`, `fix=0` | - | - | - | - | - |
| refspecs négative + non forcée (`^refs/heads/tmp/*`, `keep:pinned`), `fix=0` | - | créé | créé | créé | - |
| idem, `fix=1` | - | - | - | - | - |
| refus atomique (`pinned` non fast-forward), HEAD absent ou différent, unset/always, `fix=0` et `1` | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 | -, exit 1 |
| forme pull (`refs/heads/main` requise, `--write-fetch-head`), `fix=0` | - | créé | créé | créé | - |
| idem, `fix=1` | - | - | - | - | - |
| contraste hors GitMiro : `git fetch origin` sans refspec | - | créé | créé | créé | créé |
| `always` hérité via `GIT_CONFIG_COUNT` et `GIT_CONFIG_PARAMETERS`, `fix=0` | - | déplacé | déplacé | déplacé | - |
| idem, `fix=1` | - | - | - | - | - |
| remotes `my.remote`, `a=b`, `x.y=z`, `team/fork`, `fix=0` | - | créé | créé | créé | - |
| idem, `fix=1` | - | - | - | - | - |

Constats :

- Diagnostic confirmé : Git 2.48.2, 2.49.0 et 2.49.1 créent `refs/remotes/<nom>/HEAD` lors d'un fetch GitMiro et le
  déplacent avec `always`. Git 2.39.5 (option inexistante) et 2.50.2 (correctif amont) ne le font pas avec des refspecs
  en ligne de commande. La création suit la règle du message amont : elle n'a lieu que si la branche du HEAD distant est
  annoncée par les refspecs (protocole v2), d'où l'absence de création avec la seule refspec `keep`.
- Atomicité : quand `--atomic` refuse le fetch (refspec non forcée), aucune ref n'est écrite, `HEAD` compris, sur
  toutes les versions, avec ou sans correction.
- La correction supprime toute création et tout déplacement sur toutes les versions et pour tous les noms de remote
  testés, y compris quand `always` est hérité par `GIT_CONFIG_COUNT` ou `GIT_CONFIG_PARAMETERS`.
- Section 9 des sondes : la commande corrigée voit `local always`, `command always` (×2, hérités), puis `command never`
  en dernier : la dernière valeur l'emporte. Les entrées héritées sans rapport (`gm105.count`, `gm105.parameters`) sont
  conservées.
- `-c remote.a=b.followRemoteHEAD=never` est lu comme la clé `remote.a` (coupure au premier `=`) ;
  `--config-env=remote.a=b.followRemoteHEAD=<var>` donne bien `remote.a=b.followremotehead never` (coupure au dernier
  `=`), sur toutes les versions testées.

## 4. Tests Rust avant / après dans Docker

`cargo test --locked -- --show-output`, suite complète, avec chaque version de Git en tête du `PATH`
([in-container.sh](gm105/in-container.sh)).

| Git | Base `b05b4df7` | Correction `c5530b2f` |
|---|---|---|
| 2.39.5 (Debian) | non relancé (déjà 342/0/1 en GM-104) | **344 passed / 0 failed / 1 ignored** |
| 2.48.2 | 338 / **4 failed** / 1 | **344 / 0 / 1** |
| 2.49.0 | 338 / **4 failed** / 1 | **344 / 0 / 1** |
| 2.49.1 | 338 / **4 failed** / 1 | **344 / 0 / 1** |
| 2.50.2 | 342 / 0 / 1 | **344 / 0 / 1** |

Les 4 échecs de la base sont exactement ceux de GM-105, aux mêmes lignes : `fetch_tests.rs:249`
(`fetches_one_remote_and_reports_each_ref_change`), `fetch_tests.rs:536`
(`honours_custom_negative_and_forced_refspecs_atomically`), `fetch_tests.rs:897`
(`cancels_the_running_fetch_and_starts_no_other`), `pull_tests.rs:331`
(`refuses_diverged_and_unrelated_histories_but_reports_the_fetch`). Les 2 tests en plus après correction : le nouveau
test de régression et la séparation Diverged/Unrelated. Aucun `skipped:` n'apparaît : sur Linux (overlayfs), les noms
non UTF-8 sont acceptés et les deux tests concernés exécutent toutes leurs assertions.

## 5. Correction produit (`e71b8833`)

`fetch_one` ajoute à la commande Git, avant `fetch` :
`--config-env=remote.<nom>.followRemoteHEAD=GITMIRO_FOLLOW_REMOTE_HEAD`, avec `GITMIRO_FOLLOW_REMOTE_HEAD=never` dans
l'environnement du seul processus Git.

| Exigence | Comment elle est tenue | Preuve |
|---|---|---|
| Aucune création ni modification implicite de `refs/remotes/<remote>/HEAD` | `never` pour le remote fetché | Sondes `fix=1` (toutes versions), nouveau test |
| Niveau processus, aucune configuration persistante | `--config-env` + variable sur la commande ; rien n'est écrit dans `.git/config` | `Kept.config` comparé avant/après dans tous les tests fetch |
| Paramètres de sécurité conservés | Les `-c` de `git_command` et toutes les options de `fetch_one` restent inchangés | Diff de `fetch.rs` |
| Pas de collision `GIT_CONFIG_*` | `--config-env` s'ajoute à `GIT_CONFIG_PARAMETERS` après les valeurs héritées ; `GIT_CONFIG_COUNT`/`KEY_n`/`VALUE_n` ne sont pas touchés | Sonde 9 |
| Noms de remotes autorisés | Coupure au dernier `=` ; `.`, `=`, `/` testés. Les noms à caractères de contrôle sont déjà bloqués avant le fetch (`portable`) | Sonde 10, nouveau test (`x.y=z`) |
| Anciennes versions de Git | Clé ignorée avant 2.48 ; `--config-env` existe depuis Git 2.31 et est déjà utilisé par le push (`push_transport.rs`) | Docker 2.39.5, WSL 2.43 |
| Garanties atomiques | `--atomic` inchangé ; refus = aucune ref écrite | Sonde 6, `honours_custom_negative_and_forced_refspecs_atomically` |
| Pas de refs masquées dans les résultats | `diff()` et les rapports ne filtrent rien ; seule l'écriture par Git est empêchée | Tests inchangés, assertions intactes |
| Pas de régression Fetch, Pull, Push, Tags | Seul `fetch_one` change (fetch et pull) ; push et tags n'appellent pas `git fetch` | Suites Rust complètes, E2E Windows (section 7) |

Mécanisme existant réutilisé : `--config-env` sert déjà au push (`core.hooksPath`). `GIT_CONFIG_COUNT`
(`push_transport.rs`) n'a pas été repris : il remplacerait des entrées héritées, alors que le push ne l'emploie que dans
un environnement Git vidé (`Scratch`).

Tests :

- Nouveau : `fetch::tests::never_creates_or_moves_the_remote_head_whatever_follow_remote_head_says`. Deux remotes
  (`origin`, `x.y=z`) avec `followRemoteHEAD=always`, `origin/HEAD` pointant ailleurs que le HEAD distant. Le test
  vérifie que `origin/HEAD` reste en place, que `x.y=z/HEAD` n'est pas créé et que les changements rapportés sont
  exacts. Un hook `reference-transaction` enregistre la configuration vue par Git (`command remote.<nom>.followremotehead
  never`) : le test échoue sans correction **sur toutes les versions**, Windows Git 2.51 compris (vérifié en retirant
  la correction), et pas seulement sur 2.48/2.49.
- `pull::tests::refuses_diverged_and_unrelated_histories_but_reports_the_fetch` est scindé en
  `refuses_diverged_histories_but_reports_the_fetch` et `refuses_unrelated_histories`, sans changer d'assertion : un
  échec du premier ne masque plus le second.
- Aucune assertion existante n'est affaiblie.

## 6. Tests non UTF-8 (`c5530b2f`)

`partial_staging_tests::stages_a_hunk_of_a_non_utf8_name_with_quote_path_off` et
`reveal::tests::reports_names_the_os_cannot_represent` échouaient sur macOS en écrivant leur fixture (`fs::write`),
avant tout code produit : APFS refuse les noms non UTF-8 (EILSEQ). Aucun défaut produit n'est en cause, donc aucun code
produit n'est modifié.

Nouvel utilitaire de test `test_dirs::write_non_utf8` (`#[cfg(unix)]`) :

- renvoie `false` seulement si l'écriture échoue avec EILSEQ (92 sur macOS, 84 sur Linux, valeur exacte comparée à
  `raw_os_error`). Le test affiche alors `skipped: the file system refuses the non-UTF-8 name …` et s'arrête ;
- toute autre erreur fait échouer le test (`panic!`) ; sur les autres Unix, aucune erreur n'est tolérée ;
- sur un volume qui accepte ces noms (Linux, volume macOS non APFS), le test exécute toutes ses assertions.

Un test sauté apparaît `ok` dans la synthèse de `cargo test` : il **ne valide rien**. Il faut le repérer avec
`cargo test -- --show-output` et `grep skipped:`. C'est la convention déjà suivie par le dépôt (liens symboliques,
permissions).

## 7. Validations exécutées

| Plateforme | Commandes | Résultat |
|---|---|---|
| Windows 11, Git 2.51.0.windows.1 | `npm test` ; `npm run build` | 77/77 ; OK |
| | `cargo fmt --check` ; `cargo clippy --all-targets -- -D warnings` | OK ; OK |
| | `cargo test` | 343 passed / 0 failed / 1 ignored (le test non UTF-8 de `partial_staging_tests.rs`, `#[cfg(unix)]`, n'est pas compilé sous Windows ; celui de `reveal.rs` l'est et exécute sa branche `#[cfg(windows)]`) |
| | `npm run tauri build` (Release, MSI + NSIS) | OK (`Cargo.toml` réécrit par l'outil, restauré avant commit) |
| | E2E Release (voir ci-dessous) | 5 pilotes, tous verts |
| WSL Ubuntu, Git 2.43.0 (clone `~/gm105`) | `cargo fmt --check` ; `cargo clippy --all-targets -- -D warnings` ; `cargo test` | OK ; OK ; 344/0/1 |
| Docker, Git 2.39.5 / 2.48.2 / 2.49.0 / 2.49.1 / 2.50.2 | sondes ; `cargo test` complet | sections 3 et 4 |
| Dépôt | `git diff --check b05b4df7..HEAD` | OK |

E2E Windows Release (CDP/WebView2, dépôts temporaires et HTTP loopback), `gitmiro.exe` compilé après `c5530b2f`, lancé
sans `GCM_INTERACTIVE`/`GIT_TERMINAL_PROMPT`/`GIT_ASKPASS` hérités :

| Pilote | Périmètre | Résultat |
|---|---|---|
| `docs/gm94/e2e-remotes.mjs` | Remotes et Fetch (un remote, tous, prune, annulation, erreurs) | 65/65 |
| `docs/gm95/e2e-story.mjs` | Parcours US5.4 remotes/fetch | 62/62 |
| `docs/gm99/e2e-sync.mjs` | Pull fast-forward, Push normal, force-with-lease | 14/14 |
| `docs/gm100/e2e-global.mjs` | Pull/Push globaux, signatures, publication | 15/15 |
| `docs/gm103/e2e-tags.mjs` | Tags : création, suppression, checkout, publication | 37/37 |

## 8. Limites

- **Aucune exécution macOS native** : ni Apple Git, ni APFS, ni bundle. La correction est prouvée avec Git 2.48.2,
  2.49.0 et 2.49.1 amont sous Linux. Apple Git 2.49.0 est un dérivé d'Apple : il reste à le vérifier sur Mac.
- Le chemin « sauté » des tests non UTF-8 n'a jamais été déclenché : aucun système disponible ici ne refuse ces noms
  avec EILSEQ.
- Les sondes utilisent le transport local (`file`, protocole v2). Les tests Rust couvrent aussi HTTP loopback. Aucun
  hébergeur réel ni SSH réel.
- Git 2.48.0, 2.48.1, 2.50.0 et 2.50.1 n'ont pas été compilés. Les correctifs de sécurité 2.48.2/2.49.1 ne contiennent
  pas `c834d1a7` (comparaison GitHub) et se comportent comme 2.49.0.
- Pas de CI finale (consigne) ; la CI Ubuntu/macOS ne lance toujours pas `cargo test` (GM-107).

## 9. Checklist de validation macOS native restant à faire

Sur un Mac Apple Silicon, volume APFS, au SHA candidat exact, dans un clone isolé :

1. Consigner `sw_vers`, `uname -m`, `git --version` (Apple Git, `/usr/bin/git`) et, s'il existe, Git Homebrew.
2. `npm ci`, `npm test`, `npm run build`.
3. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`.
4. `cargo test -- --show-output > test.txt` : attendu 0 échec. `grep skipped: test.txt` doit lister exactement les
   deux tests non UTF-8, avec EILSEQ (os error 92) ; tout autre `skipped:` est à analyser. Ces deux tests ne valident
   rien sur APFS.
5. Les 4 tests fetch/pull et le nouveau test doivent passer **avec Apple Git 2.49.0** ; si Git Homebrew est installé,
   relancer avec lui en tête du `PATH`.
6. Sonde : `bash docs/gm105/probe-follow-remote-head.sh /usr/bin "$(mktemp -d)"` ; attendu : les lignes `fix=1` ne
   créent ni ne déplacent jamais `…/HEAD`.
7. `npm run tauri build` : `.app` et `.dmg` produits ; lancer l'app (smoke test) sur un dépôt temporaire avec un bare
   local : ouvrir, historique, status, commit, branches, fetch, pull, push, tags ; vérifier que le fetch ne crée pas
   `refs/remotes/<nom>/HEAD` (`git for-each-ref refs/remotes`).
8. Enregistrer versions, SHA, journaux et captures sur GM-106 ; ne revendiquer aucune validation Windows depuis macOS.
