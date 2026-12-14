# GM-98 · Destination, confirmation et exécution

La branche `feat/GM-84-branch-sync` cible `main` (`92a1dbe8`) dans la
[PR #13](https://github.com/PierreOudin/GitMiro-rust/pull/13) en draft.
Au début de la stabilisation, le HEAD local et le HEAD GitHub étaient déjà
au même SHA `c8e6582806fd01868ad1d3abeed62e156e1f7b6f` (push précédent).
Le Quality Gate reste **Not Started** jusqu’à la validation du propriétaire.

Le [contrat du push backend](../gm98-push-backend.md) couvre maintenant le
push normal, la publication, le force-with-lease, les hooks, l’upstream opt-in,
le créneau réseau et la vérification d’un résultat incertain.

## Point de reprise

Les six commits locaux `71db4782`, `d816124c`, `1972c336`, `52708f86`,
`34112927` et `33f47e1a` fournissaient la sonde de double réécriture,
l’aperçu local, `ls-remote`, l’analyse d’ascendance, le blocage des fetchs
implicites et les refus des remotes mirror ou avec helper VCS. L’observation
existante pouvait subir un changement de routage entre deux lectures de la
configuration. Elle ne pouvait donc pas autoriser une écriture. Les arbitrages
D1–D13 restent dans [GM-96](../gm96-branch-sync-audit.md#14-owner-decisions-validated-on-13-december-2026).

## B · Destination distante

`push_transport::Config::read` prend une seule lecture NUL UTF-8 de `git
config --includes --list`. Git évalue les scopes système, global, local,
worktree et command-line, ainsi que les inclusions relatives et
conditionnelles, dans le dépôt courant. `Transport::capture` rejoue en ordre
les URL et réécritures obtenues dans un dépôt bare temporaire, puis laisse
`git remote get-url --push --all` résoudre la destination. Git gère la
priorité de `pushurl`, le choix des règles `insteadOf` et `pushInsteadOf`
et leur ordre. Plusieurs URL effectives entraînent un refus avec une liste
masquée. Les remotes mirror, helpers VCS, URL hors allow-list, configurations
non rejouables et politiques de signature active ou `if-asked` sont refusés.

`Transport::command` réutilise le nom du remote avec **une seule URL
effective littérale** dans un contexte sans les règles de réécriture. Git ne
charge ni le config local/worktree d’origine, ni les configs système/globales,
ni les inclusions, ni les paramètres runtime hérités. Le répertoire Git
temporaire possède une entrée locale minimale pour le nom du remote. Les
valeurs utiles au transport sont injectées via `GIT_CONFIG_COUNT` et restent
en mémoire. Le répertoire de travail d’origine conserve la résolution des
chemins relatifs. Git nettoie ses variables de dépôt avant le service Git sur
un remote local, comme démontré par la sonde A/B. La configuration utilisateur
et les refs d’origine restent intactes pendant ces commandes.

Le contexte conserve les réglages HTTP, proxy, SSH et credentials pris en
compte, avec l’allow-list restreinte par la politique Git et les redirections
HTTP désactivées, y compris face aux réglages `http.<url>.followRedirects`.
Le chemin des hooks est capturé pour l’exécution. L’observation utilise
le service Git standard `git-upload-pack`. Une politique `push.gpgSign` active
est explicitement refusée au lieu d’être désactivée. Les sorties brutes des
serveurs et helpers restent côté Rust. Les DTO indiquent l’hôte réseau et
masquent les identifiants, chemins réseau, requêtes et fragments des URL.

La garantie porte sur le routage Git capturé. Un changement de config
visible lors d’une revalidation invalide le snapshot. Un changement suivi
d’une restauration ne peut pas rediriger la commande isolée. SSH, ses fichiers
et programmes, les credential helpers, hooks, exécutables Git, le système de
fichiers, la résolution DNS, les proxies et le routage serveur font partie de
la frontière de confiance. Ils peuvent changer ou agir avec les droits de
l’utilisateur. En particulier, le serveur doit associer les services de lecture
et d’écriture de l’URL au même dépôt. Une observation seule ne peut pas établir
l’identité du serveur au-delà des garanties du transport utilisé.

## C · Aperçu, observation et confirmation

| Entrée IPC | Contrat |
| --- | --- |
| `push_local_preview(path, request)` | `request` fixe `remote`, `destination`, `mode`, `set_upstream` (défaut `false`). Retourne branche/OID, refspec exact, destination masquée, upstream actuel et mapping demandé, état `unknown`, jeton d’aperçu. Aucun réseau. |
| `push_observe_remote(path, previewToken, operationId)` | Résout le jeton côté Rust, revalide l’intention, interroge la ref exacte via le créneau réseau GM-93/97, puis revalide avant d’enregistrer le résultat. État `present` avec OID ou `absent` si la ref exacte n’a pas été annoncée lors d’une réponse complète. Retourne une préparation `confirmable` avec jeton distinct, ou `security_refusal`. |
| `push_validate_confirmation(path, confirmationToken, typedDestination?)` | Revalide le dépôt, la branche, le contexte et le graphe figés. En force-with-lease, exige le nom court exact, sensible à la casse. Cette validation est en lecture seule et ne renouvelle aucune observation distante. |

`push::Pending` conserve un seul snapshot Rust par session. Les jetons UUID
opaques sont liés à la racine ouverte et à l’identité Git (gitdir, common dir,
objets, format). Le snapshot local lit HEAD et sa ref de branche, sans inspection
de l’index ou des changements du worktree. La lecture de l’objet et de l’upstream
interdit tout transport, même dans un clone partiel. Un nouvel aperçu et la réouverture d’un dépôt invalident les
jetons précédents. Une lecture revalidée avec succès consomme le jeton d’aperçu.
Un échec de transport renvoie `remote_unknown` avec une catégorie, sans déduire
l’absence. Les autres erreurs typées distinguent `snapshot_stale`,
`security_refusal`, `confirmation_mismatch` et `unavailable`. L’IPC ne prend
aucun OID, refspec, URL ou mode de remplacement après l’aperçu local.

`push::analyze_graph` utilise le magasin d’objets réel dans un contexte Git
temporaire sans refs de remplacement, grafts, limites shallow, commit-graph,
remotes promisor ni transport. Un dépôt shallow, un fichier de grafts, un
objet requis manquant, un format incompatible ou une énumération incomplète
bloquent la préparation. `rev-list --left-right` calcule les deux différences
de portée dans le graphe réel. Le résultat offre les OID sortants, les OID
perdus depuis la branche distante et les trois compteurs. Sur une création,
l’ensemble de l’historique de la source est sortant et l’ascendance distante
est sans objet. Une branche existante exige une preuve fast-forward en mode
normal. Une branche absente interdit le force-with-lease. Aucun fetch implicite.

## Sondes et validation

Commit d’implémentation B/C `34e25637cfa8b7a0fc7dc8df84c006dbd504ee2e`
(`feat(sync): pin push destinations and confirmation snapshots`).

- [Sonde A/B](probe-frozen-push.sh). Windows et WSL. Les deux dépôts bare
  commencent avec `main` au même OID et une ref témoin distincte. Un push à
  blanc avec la lease part vers B sous la config active modifiée. Le contexte
  figé continue d’observer et de cibler A après une règle `insteadOf`, une
  modification `pushInsteadOf`, l’ajout d’un `pushurl`, la substitution dans un
  include et les overrides des scopes système, global et commande. Le push
  éphémère final avance A, B conserve l’OID commun. Le hook `pre-push` reçoit
  le nom `origin` et l’URL d’A. Son code de refus bloque le push à blanc.
  Rejouable dans Git Bash ou WSL avec
  `git show HEAD:docs/gm98/probe-frozen-push.sh | bash`, y compris si le checkout
  Windows convertit les fins de ligne.
- Les tests Rust reproduisent le changement des routes, avec un push de sonde
  pendant que l’include actif cible B. Ils couvrent le scope worktree, la
  redirection HTTP bloquée en loopback, le replay d’un helper de credentials,
  le masquage, les jetons et leur invalidation, la preuve de graphe et l’absence
  de récupération d’objets promisor.
- WSL Ubuntu, Git `2.43.0`, Rust `1.100.1`, copie sur le système de fichiers
  Linux. `cargo fmt --check` et `cargo clippy --locked --offline --all-targets
  -- -D warnings` passent. `cargo test --locked --offline` donne 284 réussites,
  0 échec et 1 test de comparaison JGit ignoré. Les 10 tests GM-98 passent.
- Windows, Git `2.51.0.windows.1`, Rust `1.94.0`. `cargo fmt --check`,
  `cargo clippy --locked --offline --all-targets -- -D warnings` et
  `cargo test --locked --offline -- --test-threads=8` passent, avec 283 réussites,
  0 échec et 1 ignoré pour la suite complète. Ce passage couvre le code produit
  de `34e25637`. Seule la fixture HTTP a été retouchée ensuite pour rendre
  explicite le mode bloquant du socket accepté sous Winsock. Les contrôles de
  formatage et Clippy ainsi que `cargo test --locked --offline push::tests
  -- --test-threads=8` repassent sur le commit livré, avec 10 réussites.

## Exécution du push confirmé

Commit d’implémentation `2a7f4a35f7c1c56078f45847b377fcdc4ec48d72`.

- `push_execute::confirmed_push` revalide et consomme le jeton du
  snapshot, puis lance Git avec une lease explicite et un seul refspec.
  `push_transport::install_push_hook` laisse Git piloter le hook avec
  stdin et arguments natifs. Le relais rend le dépôt réel accessible au
  hook pendant que le transport du push reste figé.
- Le même créneau couvre fetch, pull, push et relecture distante.
  `push_execute::recheck` relit uniquement la destination du snapshot
  après un résultat incertain. La fixture A/B d’annulation vérifie que la
  relecture résiste au changement de l’URL configurée et n’écrit aucune ref.
- Le suivi local utilise une comparaison de l’OID précédent. Si les
  destinations de fetch et de push divergent, GitMiro laisse la ref de
  suivi et l’upstream en place. Les refus des hooks locaux sont rapportés
  séparément de la réussite distante.
- Le test de masquage sans userinfo vérifie aussi que le chemin réseau
  ne remonte pas dans l’aperçu.

### Contrôles de l’exécution

- Windows avec Git `2.51.0.windows.1`. Formatage et Clippy strict passent.
  La suite Rust complète (`--test-threads=8`) donne 292 réussites, 0 échec
  et 1 ignoré, dont 19 tests GM-98 réussis.
- WSL Ubuntu avec Git `2.43.0`. Formatage et Clippy strict passent.
  La suite Rust complète donne 293 réussites, 0 échec et 1 ignoré,
  dont 19 tests GM-98 réussis.
- Debian 12, image locale `rust:1.94-bookworm`, sans réseau. La sonde A/B
  passe avec Git `2.39.5`. Les 19 tests GM-98 passent aussi avec le binaire
  et les helpers Debian exécutés sous WSL. Sur la suite complète de ce
  montage, 292 tests passent, 1 est ignoré et un test de clone 401 échoue.
  Git omet déjà le userinfo dans ce diagnostic. Le test exige à la place
  le marqueur de masquage. L’échec a été reproduit avec le même Git sur le
  commit de référence `6f1f741a`, avant l’exécution GM-98.

## Stabilisation

Le commit `d734c4244058e76f08f3bad66b9ea92fcfb5689b` corrige l’attente du
test clone 401. Le commit `1170ec9023b9ae85e09bf5fde855d4624f1e82c8`
ajoute la raison IPC `fetch_destination_not_shared` et étend les preuves
des trois modes, du suivi opt-in et de l’annulation sans modifier le moteur
d’écriture. Le [contrat IPC et la matrice des critères](../gm98-push-backend.md)
associent les garanties à leurs fixtures.

### Diagnostic clone 401

`clone_tests::reports_a_refused_authentication_without_leaking_the_url_user_info`
exigeait le marqueur `http://***@127.0.0.1` dans le message assaini.
Le serveur loopback renvoie un 401 avec un challenge Basic. Le diagnostic
Git brut a été reproduit avec le même exécutable et les mêmes helpers Debian
sur deux assemblages.

| Environnement | Diagnostic Git brut avec userinfo synthétique | Test d’origine |
| --- | --- | --- |
| Docker Debian 12, image `rust:1.94-bookworm`, Git `1:2.39.5-0+deb12u3`, libcurl GnuTLS `7.88.1-10+deb12u14` | `could not read Password`. L’URL contient le userinfo. | Passe sur `92a1dbe8`, `6f1f741a`, `c8e65828`. |
| Binaires Debian sous WSL Ubuntu, libcurl GnuTLS `8.5.0-2ubuntu10.16` | `could not read Username`. Git a déjà omis le userinfo. | Échoue sur `92a1dbe8`, ainsi que `6f1f741a` et `c8e65828` dans le contrôle précédent. |

Les assemblages diffèrent sur les bibliothèques liées et le résultat observé.
La suite Docker native a servi de référence de livraison. Le test accepte
maintenant l’hôte et le port exacts avec ou sans le marqueur, exige toujours
la classification « Authentication failed » et l’absence du secret, et
vérifie la suppression du clone partiel. Le test unitaire du masque userinfo
et le test de masquage des queries et fragments, y compris d’une URL
réécrite, restent en place. Le comportement produit du clone est inchangé.
Le test corrigé passe également avec les binaires Debian et les
bibliothèques Ubuntu sur le SHA de livraison.

### Validation de livraison

SHA des sources vérifiées `1170ec9023b9ae85e09bf5fde855d4624f1e82c8`.

| Environnement | Contrôles | Résultat |
| --- | --- | --- |
| Windows, Git `2.51.0.windows.1` | `cargo fmt --check`, `cargo clippy --locked --offline --all-targets -- -D warnings`, `cargo test --locked --offline -- --test-threads=8` | Formatage et Clippy OK. 294 tests réussis, 0 échec, 1 ignoré. |
| WSL Ubuntu, Git `2.43.0` | `cargo fmt --check`, `cargo clippy --locked --offline --all-targets -- -D warnings`, `cargo test --locked --offline`, sur une archive du SHA | Formatage et Clippy OK. 295 tests réussis, 0 échec, 1 ignoré. |
| Docker Debian 12, Git `2.39.5`, réseau déconnecté | `cargo test --locked --offline` et les deux sondes de destination, sur une archive du SHA | 295 tests réussis, 0 échec, 1 ignoré. Sondes réussies. Les 18 432 appels relevés par le wrapper Git pendant les tests indiquent tous `git version 2.39.5`. |

Les 21 tests Rust de push ont réussi sur les trois environnements. Le test
ignoré est la comparaison de référence JGit. Les fixtures de transport
utilisent des dépôts éphémères ou loopback. La matrice et la frontière de
confiance sont décrites dans le [contrat backend](../gm98-push-backend.md).
`git diff --check` passe sur l’ensemble de la Story depuis `92a1dbe8`.

### Reprise

L’intégration GM-99 peut s’appuyer sur les commandes et phases décrites dans
le [contrat IPC](../gm98-push-backend.md#contrat-ipc). La validation globale
de l’UX, la CI et les revues de la Story relèvent du jalon GM-100. Les
résultats de l’étape locale et le résultat distant sont à afficher séparément.
