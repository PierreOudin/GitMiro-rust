# GM-101 — Audit Kotlin des tags et politique de signature

État : audit livré, sans code produit. Cette note prépare GM-102 et GM-103; aucun contrat IPC ci-dessous n’est implémenté.

## Baseline et checklist

| Critère GM-101 | État | Preuve |
| --- | --- | --- |
| GM-85 / GM-101 consultés; statuts mis à jour | Fait | Notion : les deux `In Progress`, Quality Gate `Not Started` |
| Arbre initial propre; `main` synchronisée en fast-forward; branche Story unique | Fait | `main@cafedc87d5391a011129542653c7bbbf980e16c2`; `feat/GM-85-tag-management` |
| Baseline US5.5 identifiée | Fait | Merge PR #13 `cafedc87…`, parent US5.4 `92a1dbe8…` |
| Sources Kotlin examinées en lecture seule | Fait | `D:\WS\GitMiro`; aucun changement dans le dépôt de référence |
| Backend Rust existant et garanties réutilisables examinés | Fait | Modules énumérés ci-dessous, baseline `cafedc87…` |
| Modèle Git, signature, mutations locales et distantes, navigation/checkout analysés | Fait | Sections 3–9 |
| Sondes Windows Git 2.51 et WSL Git 2.43 exécutées | Fait | `docs/gm101/windows-git-2.51.txt`, `docs/gm101/wsl-git-2.43.txt` |
| Debian Git 2.39.5 via `rust:1.94-bookworm` | Fait après redémarrage Docker Desktop | Sondes complètes PASS; Git observé `2.39.5`; divergence `tag.forceSignAnnotated` reproduite, voir `docs/gm101/docker-debian-git-2.39.5.txt` |
| GPG avec trousseau éphémère | Fait sous WSL | Même journal WSL; GnuPG 2.4.4 |
| CI, tests applicatifs, revue Story, PR | Hors périmètre GM-101 | Aucune CI finale, aucune revue globale, aucune PR |

**Référence exacte :** dépôt `PierreOudin/GitMiro-rust`, `main` attendue `cafedc87d5391a011129542653c7bbbf980e16c2` (merge PR #13 / US5.5), vérifiée sur `origin/main` et localement. `main` locale était à `92a1dbe8…`, un commit en retard; `git pull --ff-only origin main` l’a avancée exactement à la baseline. L’arbre de travail initial était propre. Branche créée depuis cette baseline : `feat/GM-85-tag-management`. Aucun nom de branche locale existante supprimé. La validation macOS restante de US5.5 demeure une dépendance explicite; GM-84/GM-100 n’ont pas été modifiés et leur CI n’a pas été relancée.

## 1. Audit Kotlin observé en lecture de code

Référence locale consultée : `D:\WS\GitMiro` (Isipharm/GitMiro), uniquement en lecture. Les constats ci-dessous ne sont pas des résultats de tests Kotlin.

| Source | Comportement observé | Limite pour la parité Rust |
| --- | --- | --- |
| `data/.../git/tags/GetTagsGitAction.kt` | `tagList().call()`, puis peel JGit si nécessaire; chaque ref est mappée, sans tri explicite dans l’action. | La liste et le peel ne conservent pas le type de l’objet ni les métadonnées annotées. |
| `data/.../mappers/JGitTagMapper.kt`, `domain/.../models/Tag.kt` | DTO : OID de commit supposé (`peeledObjectId ?: objectId`), OID porté par la ref, nom complet `refs/tags/...`; l’UI dérive le nom court. | Une cible tree/blob ou un tag imbriqué peut être présenté à tort comme commit. Message, tagger, signature et type léger/annoté ne sont pas représentés. |
| `data/.../git/tags/CreateTagGitAction.kt` | Parse le hash fourni en OID et `RevWalk.parseCommit`, puis crée toujours un tag annoté sur ce commit exact; aucun `force` demandé. | Pas de création légère, message saisi par l’utilisateur non transmis ici, pas de snapshot ni de CAS de ref visible. |
| Même action | Lit `tag.gpgSign`, `gpg.format`, `user.signingkey` depuis la config JGit; si signature demandée, format `gpg` ou `ssh` et clé requis; formats inconnus ou clé absente lèvent une erreur. | `tag.forceSignAnnotated`, `gpg.program`, configuration de vérification, inclusions/worktree et détails de la résolution complète ne sont pas traités explicitement dans cette action. |
| `data/.../git/signers/{SshSigner,AppGpgSigner}.kt` | Signature déléguée à un signer JGit SSH ou BouncyCastle GPG. SSH redemande une passphrase via l’application; GPG réessaie certains échecs de passphrase. | Ce n’est pas le contrat natif des agents/pinentry/programmes Git CLI. L’audit ne lit aucune clé personnelle. |
| `data/.../git/tags/DeleteTagGitAction.kt` | Appelle `tagDelete().setTags(tag.name)` sur le nom de la ref fourni. | Aucun OID attendu n’est passé à l’action; le code visible ne compare pas atomiquement le tag affiché au tag supprimé. |
| `app/ui/SidePanel.kt`, `ui/context_menu/TagContextMenu.kt` | Panneau affiche `simpleName`; clic sélectionne le tag; menu propose checkout et suppression. Pas de bouton de création dans l’en-tête Tags. | Le panneau ne montre ni cible, ni type, ni signature. L’ordre reçu est affiché tel quel. |
| `ui/dialogs/CreateTagDialog.kt`, `CreateTagViewModel.kt` | Création déclenchée depuis un commit de l’historique; dialogue demande un nom non vide puis se ferme en lançant l’action. | Validation visible limitée à `isNotBlank`; pas de choix de type/message/signature ni de confirmation de collision. |
| `RepositoryOpenViewModel.selectTag` | Résout `tag.commitHash` vers un commit puis sélectionne `SelectedItem.TagItem`. C’est navigation/selection d’historique, sans checkout dans cette fonction. | La résolution suppose déjà que `commitHash` est bien un commit. |
| `CheckoutCommitGitAction.kt` | `git.checkout().setName(hash).call()` via JGit; action réellement mutante, et non simple navigation. | Dans ce chemin tag, pas de confirmation détachée, snapshot visible du travail local, ni OID de ref tag revalidé avant checkout. Les refus JGit et protections internes ne sont pas évalués par lecture seule. |
| `PushBranchGitAction.kt` | Paramètre `pushTags` opt-in conditionne `setPushTags()` sur un push de branche vers son tracking. | Option liée à l’action de push de branche, pas à un seul tag choisi. Elle ne sert pas au futur contrat « publier ce tag ». |
| Use cases / tâche UI | Actions Create/Delete/Checkout passent par le `UseCaseExecutor`; tâches et notifications d’erreur/réussite existent. Le menu supprime directement via l’action. | Aucune confirmation dédiée visible pour la suppression; une notification d’erreur ne remplace pas un CAS après confirmation. |

### Matrice de parité Kotlin/Rust proposée

| Capacité | Kotlin constaté | Contrat Rust recommandé | Écart volontaire |
| --- | --- | --- | --- |
| Liste/tri | Toutes refs tag; ordre pas explicité dans l’action ni panneau. | `for-each-ref`, tri explicite `refname` sous `LC_ALL=C`, nom complet et court. | Ordre déterministe documenté au lieu de dépendre de l’ordre JGit. |
| Léger/annoté | Les types sont aplatis; création annotée uniquement. | Rapporter mode et type; prendre en charge léger et annoté si l’UI le demande. | Préserver le modèle objet Git réel plutôt qu’un seul `commitHash`. |
| Commit cible | Mapper utilise peelé ou OID direct comme hash de commit. | `commitId` seulement quand le peel récursif aboutit à un objet commit. | Tree/blob affichés sans faux lien d’historique. |
| Création | Commit cible fourni; toujours annoté; contrôles JGit. | OID complet d’un commit; ref CAS absente; mode explicite; message/tagger distincts. | Refus explicite de toute ambiguïté ou collision, y compris course. |
| Signature | Signer SSH/GPG applicatif; configuration partielle lue directement. | Git CLI et ses programmes/agents existants; aucun fallback ou override silencieux; résultat d’échec explicite. | Garder Git comme frontière de confiance, pas introduire un magasin de clés GitMiro. |
| Suppression | Nom seul, aucune comparaison OID visible dans l’action. | Confirmation avec OID; `update-ref --no-deref -d <ref> <old-oid>`. | Refus strict si la ref bouge. |
| Navigation | Sélection tag dans l’historique; résolution commit. | Navigation pure vers l’OID commit après peel. | Navigation séparée du checkout et sans mutation. |
| Checkout | JGit checkout par hash. | Confirmation distincte et checkout détaché protégé par snapshot. | Pas d’auto-stash/force; confirmer l’état et le commit exacts. |
| Publication | `pushTags` peut être demandé avec push de branche. | Opération de tag seule, destination figée, observation et confirmation. | Aucun push implicite depuis création ou push d’une branche. |

## 2. Audit Rust et réutilisation

État de référence lu : `src-tauri/src/{branches.rs,remotes.rs,fetch.rs,pull.rs,push.rs,push_execute.rs,push_transport.rs,lib.rs}` et contrats GM-87/88/91/93/96/97/98. Aucun fichier produit Rust/React n’a été modifié.

- **Processus Git :** `git_command()` pose `GIT_TERMINAL_PROMPT=0`, stdin nul, `core.fsmonitor=false`, `log.showSignature=false`; sous Windows il applique `CREATE_NO_WINDOW`. Les runners limitent stdout/stderr et terminent les processus dépassant les timeouts. Appeler exclusivement ce wrapper; ne pas lancer `Command::new("git")` directement.
- **Snapshots :** branches GM-87/88 lient jeton au dépôt, HEAD, status, empreinte des fichiers modifiés/non suivis, ref et OID; refus si conflits/opération Git/unverifiable. Remotes GM-92/93 lient la config effective (avec scope) et `refs/remotes/*`. Les tokens de confirmation de GM-98 sont stockés côté Rust et consommés à l’exécution. Réutiliser des DTO/actions tag spécifiques qui suivent ces motifs; ne pas bâtir un moteur générique d’intentions.
- **Refs/OIDs :** `history_refs()` s’appuie déjà sur `for-each-ref`, admet OID 40/64 hex, collecte les refs locales/distantes/tags et mappe les tags peelés vers les commits pour les pointes d’historique. Ce DTO perd délibérément l’objet tag et les métadonnées. `is_object_id()` ne valide pas à lui seul l’existence, l’algorithme du dépôt ni le type commit. `branches.rs` montre le pattern sûr `check-ref-format`, `rev-parse --verify`, comparaison de l’OID complet et passage de noms après `--`.
- **Mutations :** `AppState.mutation` séquence writers locaux; `Fetches` fournit un créneau réseau partagé fetch/pull/push. Les writers attendent/refusent pendant push, les lectures et cancel restent possibles selon l’action. Les tags locaux doivent prendre le verrou mutation et bloquer pendant opérations incompatibles; la publication doit prendre le même créneau réseau que GM-98.
- **Transport distant :** `push_transport.rs` capture URL effective, `pushurl`, rewrites, réglages d’auth/proxy/SSH/hooks et protocoles, puis rejoue ces valeurs dans un dépôt scratch isolé. `push.rs` stocke une intention après observation; `push_execute.rs` lie le push au refspec/OID/destination et fournit vérification explicite après `remote_unknown`. Le design tag peut réutiliser cette infrastructure de transport, hooks, annulation et vérification, mais doit ajouter un `refs/tags/<name>` exact et le mode de lease « absent ». Le modèle GM-98 existant cible uniquement une ref `refs/heads/*`; ne pas l’étendre sans limites aux tags.
- **Hooks/erreurs :** hooks sont conservés dans le contexte transport figé; les hooks et filtres configurés restent exécutables selon la frontière de Git. Les sorties brutes restent backend; erreurs réseau redacted. Une annulation ou perte de réponse ne permet jamais d’affirmer que le remote n’a rien écrit.
- **Checkout :** `branches::checked`, empreinte locale et refus d’opération/conflit sont réutilisables conceptuellement. `branches::switch()` vise uniquement `refs/heads/*`; tag checkout exige un chemin dédié à `git switch --detach`, aucun changement de ref de branche, plus la protection `--no-overwrite-ignore` et les vérifications après Git. L’historique actuel peut déjà afficher le commit pelé, sans faire muter HEAD.
- **Fixtures :** les tests Rust existants créent des dépôts temporaires avec Git CLI; les sondes GM-101 suivent ce modèle et n’utilisent ni dépôt utilisateur ni hébergeur réel.
- **Effet de bord de confiance :** le wrapper précise que les hooks, filtres et programmes de signature d’un dépôt non fiable peuvent s’exécuter. Ne jamais présenter la commande Git comme sandboxée. Lister les tags ne doit pas invoquer `gpg.program` ni vérifier automatiquement une signature.

## 3. Modèle de liste et contrat d’objets Git

`for-each-ref` doit produire au minimum `%(refname)`, `%(objectname)`, `%(objecttype)`; les champs `*objectname`/`*objecttype` sont utiles pour diagnostic mais insuffisants pour un contrat stable. Les sondes montrent que `%(objectname)` préfixé par `*` révèle un seul niveau en WSL Git 2.43 mais un objet plus profondément pelé pour le tag imbriqué en Windows Git 2.51. Faire une boucle explicite sur `cat-file -t`/`cat-file -p` ou utiliser un `^{}` vérifié pour le peel récursif, et conserver chaque lien d’objet.

DTO provisoire `TagEntry` :

| Champ | Sens / règle |
| --- | --- |
| `refname`, `shortName` | `refs/tags/x` et `x`; toujours passer le nom complet au backend. |
| `refObjectId`, `refObjectType` | OID stocké par la ref et type réel obtenu par Git (`commit`, `tag`, `tree`, `blob`, ou invalide/manquant). OID 40 ou 64 selon format Git. |
| `mode` | `lightweight` si l’objet référencé n’est pas un objet `tag`; `annotated` si oui. |
| `tagObjectId` | OID de l’objet tag de tête pour tag annoté, sinon `null`. Pour une chaîne imbriquée, garder la suite sous `objectChain`. |
| `directTargetObjectId`, `directTargetType` | Valeurs du header de l’objet tag courant; pour lightweight elles valent ref OID/type. |
| `peeledObjectId`, `peeledObjectType` | Objet final atteint en suivant récursivement les objets `tag`; peut être commit/tree/blob, manquant ou invalide. |
| `commitId` | OID final seulement si `peeledObjectType == "commit"`; sinon `null`. La résolution d’un commit est vérifiée par Git. |
| `message`, `taggerName`, `taggerEmail`, `taggerDate` | Présents seulement si annoté. Le tagger est distinct de l’auteur/committer du commit cible. Dates/Git headers lus depuis l’objet tag brut. |
| `messageEncoding`, `messageBytesBase64?` | Ne jamais perdre silencieusement les octets non UTF-8. Afficher texte seulement quand décodage valide; base64 facultatif pour restitution fidèle. |
| `signature` | `absent` ou `present_unverified`; une détection d’en-tête n’affirme ni validité cryptographique ni confiance de clé. |
| `objectChain` | Pour tags imbriqués, liste bornée des OIDs/types et métadonnées tag nécessaires à distinguer ref, tag externe et commit final. Refuser chain trop profonde/invalide avec erreur contrôlée. |

Les sondes confirment : lightweight ref directement sur commit; annotated ref sur objet `tag`; nested tag → tag → commit; annotated tag peut cibler tree/blob; message non UTF-8 conserve `0xff` dans l’objet. `for-each-ref` rend un ordre par nom explicite; proposer `LC_ALL=C` + `--sort=refname` (équivalent à une comparaison stable case-sensitive des refs UTF-8 rendues). Ne pas trier par version tant qu’aucune préférence produit ne l’exige.

## 4. Création et suppression locales

### Création

1. Entrée IPC = snapshot de préparation lié au repo, nom, OID complet de commit affiché, mode choisi, message si annoté. Le commit doit exister et `rev-parse --verify --end-of-options <oid>^{commit}` doit retourner exactement l’OID soumis; confirmer SHA-1/SHA-256 du dépôt, ne pas accepter abréviation ou OID de tag/tree/blob.
2. Valider `refs/tags/<name>` avec `git check-ref-format`; envoyer chaque argument séparément à `git_command`, jamais concaténer shell. Utiliser les formes full ref et `--` aux options qui le supportent. Les noms `-...` sont refusés par `git tag`; les noms Git « `CON`, `AUX`, `NUL`, `COM1` » sont acceptés par `check-ref-format`, donc une validation spécifique Windows est requise même quand le dépôt est testé sous Linux. Refuser aussi noms case-colliding et les alias fichiers/répertoires dangereux pour le backend ref multi-OS.
3. Créer léger/annoté selon choix, sans `--force`, `-f`, remplacement, push ou changement de branche. Une collision existante ou course doit échouer sans déplacer de ref. Pour garantir absence atomique avec `update-ref`, construire l’objet annoté puis créer `refs/tags/name` avec ancien OID attendu vide; léger utilise commit OID. Si construction échoue, l’objet Git éventuellement orphelin est sans ref et sans publication.
4. Relire ref/OID/type après écriture avant de déclarer succès. Le test montre `git tag <name> 000…` peut réussir tout en laissant un ref non résoluble: Git ne prouve donc pas que chaque OID utilisateur existe. Valider existence et type commit **avant** mutation.
5. Un mouvement externe de la branche courante ne redirige pas cette opération: elle est liée au commit OID choisi. Revalider existence et snapshot de repo au moment de confirmation. Une GC/outil externe concurrent demeure en dehors du verrou applicatif.

### Suppression locale

Dialog de confirmation affiche ref complète/courte, type et OID tag attendu; après confirmation Rust relit sous verrou et exige que `refs/tags/name` soit directe, non symbolique, toujours présente et au même OID. Suppression par `git update-ref --no-deref -d refs/tags/name <expected-oid>` réalise comparaison et suppression atomiques. Si l’OID a bougé, erreur stale et garder la nouvelle ref; aucun retry/force. Le test stale-OID est refusé et le bon OID est supprimé. Aucun autre tag, branche, commit, ref distante ou arbre de travail ne doit être écrit/supprimé.

## 5. Politique de signature

### Réglages à considérer

`tag.gpgSign`, `tag.forceSignAnnotated`, `gpg.format`, `gpg.program`, `gpg.ssh.program`, `gpg.ssh.defaultKeyCommand`, `gpg.ssh.allowedSignersFile`, `gpg.ssh.revocationFile`, `user.signingKey`, scopes system/global/local/worktree/command, includes/`includeIf`/worktree, ainsi que l’identité committer qui sert au tagger. Lire config avec Git et ses règles de priorité/inclusion; ne jamais lire les octets de clés. La vérification est une action différente de la signature et dépend des trust stores locaux.

Git sait sélectionner le format et lancer ses programmes, agents et helpers. GitMiro ne doit ni extraire les clés, ni implémenter son propre signer, ni remplacer les settings par `--no-sign`/configuration forcée. `GIT_TERMINAL_PROMPT=0` et stdin nul évitent les invites terminal; pinentry graphique, agent SSH ou prompts du programme restent dans la frontière de confiance des outils utilisateur. Placer un timeout contrôlé, tuer l’arbre de processus à l’annulation et présenter l’échec sans enregistrer le secret ou le stderr brut. Ne pas promettre que toutes les interactions pinentry sont supportées.

### Matrice observée / contrat

| Cas | Sémantique voulue | Résultat GM-101 |
| --- | --- | --- |
| Tag léger, aucune politique | Objet/ref vers OID choisi; non signé. | Écriture lightweight observée. |
| Tag annoté, aucune politique | Objet tag non signé, avec message/tagger. | Écriture annotated observée. |
| Tag annoté explicitement signé (`-s`) | Git choisit format/programme/clé configurés; échec = aucun ref. | SSH signé puis `verify-tag` réussi avec clé éphémère sur Git 2.43 et 2.51; GPG isolé signé et vérifié sous WSL. |
| `tag.gpgSign=true`, pas de clé SSH | Git refuse la création, aucun ref. | Refus sur Git 2.43 et 2.51. |
| `tag.forceSignAnnotated=true`, tag annoté par `-m`, clé SSH absente | Signer ou refuser; jamais silencieusement non signé. | Git 2.51 refuse; Git 2.43 sort succès avec objet `tag` non signé après erreur « Couldn't load public key ». Différence de version reproduite. |
| Programme absent / `gpg.program` erroné | Refus lisible, aucun tag non signé. | Pas de test indépendant du programme absent. |
| Clé protégée/passphrase, agent, pinentry ou invite terminal | Utiliser Git/outil existant si compatible; sinon erreur/cancel/timeout, aucun fallback. | Clé éphémère SSH non protégée testée; flow interactif non testé. GPG 2.4.4 isolé testé sans passphrase. |
| Lightweight avec `tag.forceSignAnnotated` seul | Réglage ne transforme pas le choix explicitement léger en signature; si policy `tag.gpgSign`, appliquer la règle Git et signaler mode final. | À sonder au moment GM-102; ne pas supposer que `-a` préserve cette config. |

**Contrat recommandé :** rendre le type final réel et la signature décelée; effectuer toute signature via Git. Pour une signature exigée par l’intention ou la config, faire refuser la création si Git ne peut pas produire un objet signé. Tester chaque config sur les Git supportés et fournir un test postcondition `cat-file tag` détectant signature présente avant succès. La signature détectée n’est jamais présentée « vérifiée » sans une vérification cryptographique séparée explicitement configurée.

## 6. Publication distante

Opération non destructive distincte, un tag explicitement choisi par opération.

1. Préparer avec remote sélectionné, config/token courant et `Transport` GM-98; figer URL push effective unique et protocole. Refuser miroir, VCS helper, URL multiple, signature push/config non supportée ou destination non sûre comme le transport existant.
2. Observer uniquement `refs/tags/<name>` côté destination à cette URL figée. Résultat absent ou OID direct exact (objet tag annoté ou objet léger); ne pas remplacer l’OID par son commit pelé. L’observation ne modifie aucune ref ni `FETCH_HEAD`.
3. Confirmation visible identifie remote/destination redacted, tag et OID source attendu, plus absence distante observée. Au push utiliser le refspec littéral `<source-oid>:refs/tags/<name>` et une lease explicite vide `--force-with-lease=refs/tags/<name>:` (cas absent seulement). La sonde montre le serveur bare accepte une création vide-leased et refuse la création concurrente dans `pre-push`. Pas de lease sur valeur présente: refuser toute collision/mise à jour, pas de remplacement même à OID différent.
4. Ne jamais appeler `--tags`, `--follow-tags`, wildcard, force brut, suppression distante, push implicite ou batch multi-tags. Hooks et règles serveur restent actifs. Ne pas désactiver la protection du serveur.
5. Réutiliser cancel et réseau inconnu GM-98. Après hook refusé, cancel ou réponse perdue, rapporter état inconnu si l’écriture n’est pas prouvée; fournir une vérification distante explicite liée au contexte/destination d’origine et comparer OID **tag object** exact. Aucune relance automatique; les hooks peuvent exécuter des actions externes.

GM-103 doit conserver la dépendance à US5.5/GM-84 : audit publication préparé maintenant, implémentation distante seulement après validation macOS restante. Aucun push tags implémenté pendant GM-101.

## 7. Navigation et checkout

- **Naviguer dans l’historique :** résoudre le peel de tag vers commit; demander/afficher cette entrée dans l’historique. Aucune écriture HEAD/ref/index/fichier. `commitId=null` pour tree/blob. Actuel Rust sait déjà peler refs tags pour construire les pointes de commit et charger les pages d’historique, mais n’expose pas une liste de tags enrichie.
- **Checkout réel :** action séparée, confirmation explicite « HEAD détachée » avec commit OID complet de peel. Snapshot inclut HEAD, index, tracked/untracked local et opérations actives; vérifier conflits, opérations merge/rebase/cherry-pick, sous-modules/worktree, fichiers ignorés et collisions. Réutiliser refus/token checkout des branches et `git switch --detach --no-overwrite-ignore --no-recurse-submodules -- <commit-oid>` ou équivalent `checkout --detach`; pas de `--force`, `--merge`, stash, reset ni écriture de ref tag. Relire HEAD/index/status après Git et rapporter résultat incertain si le processus a échoué après déplacement. Le checkout detached est lié au worktree ouvert; les branches d’un linked worktree ne doivent pas être déplacées.

La sonde confirme que checkout détache HEAD; un changement local qui serait écrasé est refusé par Git. Les fixtures d’audit ne couvrent pas encore l’ensemble indexé/non suivi/ignoré/sous-module/travail en cours; GM-102/104 devront les couvrir avant livraison produit.

## 8. Contrats IPC provisoires (aucun implémenté)

| Commande candidate | Entrée liée à confirmation | Résultat / garde-fou |
| --- | --- | --- |
| `list_tags(path)` | Dépôt ouvert seulement | `tags[]`, `token`; aucun signer/hook/network. DTO §3. |
| `prepare_tag_create(path, request)` | `name`, `targetCommitId`, `mode`, `message?` | Vérifie refname/OID/type/collision/signing policy et snapshot; rend token et preview sans muter. |
| `create_tag_confirmed(path, token)` | Jeton server-held à usage unique | Revalide snapshot/config/tag absent, exécute Git et vérifie type/OID/signature réelle; résultat borné. |
| `prepare_tag_delete(path, refname, expectedRefObjectId)` | Nom complet + OID montré | Retourne confirmation explicite liée à HEAD/status/ref. |
| `delete_tag_confirmed(path, token)` | Token + ref/OID gardés serveur | `update-ref --no-deref -d ref expected`; `stale_ref` si différence. |
| `navigate_tag_commit(path, refname, expectedRefObjectId)` | Ref et OID snapshot | Résout commit sans écrire; résultat `commitId|null` pour non-commit. |
| `checkout_tag_commit(path, token)` | Confirmation detached + `commitId` exact | Revalide snapshot/commit; checkout safe; résumé HEAD/status actualisé. |
| `observe_remote_tag(path, request)` | Remote, tag name/OID, config token/op id | Destination effective figée et read-only observation absent/present. Créneau réseau. |
| `publish_tag_confirmed(path, token, operationId)` | Token qui fixe destination/refspec/source OID et absence | Push exact par empty lease; sortie état publié/rejeté/inconnu; pas d’auto-retry. |
| `recheck_remote_tag(path, verificationToken, operationId)` | Contexte de résultat inconnu | Lecture distante seulement; compare OID ref tag exact. |

Reprendre conventions Serde/DTO actuelles : réponse Rust `snake_case`; paramètres IPC camelCase par défaut Tauri. Les tokens sont aléatoires, gardés côté Rust, liés au root et remplacés/consommés après confirmation; aucune donnée de clé, secret ou sortie brute en DTO. Adapter les noms au schéma Tauri définitif pendant GM-102/103.

## 9. Arbitrages à valider avant GM-102

1. **Modèle détaillé de tags.** Recommandation : DTO conserve ref OID, tag object OID, cible directe, peel final/type, commit nullable et chaîne nested; Alternatives : conserver seulement commitHash/nom (perd fidélité) ou une chaîne entièrement brute (complexité UI). Justification : les refs peuvent viser tags/tree/blob et les versions Git pèlent différemment. Risque : DTO plus riche. Impact : modèle backend GM-102, affichage GM-103.
2. **Tri.** Recommandation : `refname` ordinal sous locale `C`, tri stable par défaut. Alternative : versionsort utilisateur. Justification : Kotlin n’impose aucune préférence de version. Risque : l’ordre courant varie peut-être déjà selon JGit. Impact : GM-102 liste, GM-103 UX.
3. **Noms Windows.** Recommandation : Git check-ref-format + refus commun portable pour noms incompatibles Windows et collisions insensibles à la casse/namespace. Alternative : dépendre de FS/Git actif (Linux pourrait créer un nom non portable). Risque : noms valides Git refusés de façon plus stricte. Impact : GM-102 create; documenter messages/UI GM-103.
4. **Signature comme policy, pas préférence.** Recommandation : laisser Git résoudre ses scopes/inclusions et signer; inspecter la postcondition de tag annoté; refus si signature manquante ou signer échoue. Pour `tag.forceSignAnnotated`, ne pas transmettre aveuglément `-a` et supposer config respectée: Git 2.43 et 2.51 ont divergé sur le probe avec clé absente. Alternatives : exposer explicitement l’état/config incompatible et bloquer; ne jamais forcer `--no-sign`. Justification : échec Git signé doit rester échec. Risque : config exotique peut nécessiter refus contrôlé; aucune clé personnelle lue. Impact : GM-102 create/errors, GM-103 choix/feedback.
5. **Messages non UTF-8.** Recommandation : décodage UTF-8 strict et métadonnée/base64 quand invalide; ne pas normaliser les octets signés. Alternative : lossily display. Risque : encodage base64 plus payload DTO. Impact : GM-102 parser/DTO, GM-103 affichage placeholder.
6. **Suppression.** Recommandation : confirmation front + expected ref OID et `update-ref --no-deref -d` CAS; stale = arrêt, jamais forcer. Alternative : `git tag -d` par nom (race). Justification : conserve exactement l’objet que l’utilisateur a confirmé. Risque : adaptation d’erreur/ref symbolique. Impact : GM-102 API, GM-103 modal.
7. **Publication.** Recommandation : un tag par opération; URL push unique figée GM-98; refspec exact et lease vide; collision/ref concurrente refusée; recheck explicite en outcome inconnu. Alternative : sélection multiple ou `git push --tags` (périmètre et erreurs croissent). Justification : limites prévisibles. Risque : plusieurs confirmations pour plusieurs tags. Impact : GM-103 et dépendance validation macOS US5.5.
8. **Checkout.** Recommandation : une action séparée, detached confirm, snapshot complet et protections de switch de branche, aucun stash/force. Alternative : navigation seulement sans checkout tag. Justification : UI existante appelle déjà checkout réel, mais la responsabilité de l’utilisateur diffère. Risque : état local/wt change entre preview et action; snapshot et Git restent gardes. Impact : GM-103 UX, GM-102 backend.
9. **Répartition GM-102/103/104.** Recommandation : GM-102 = contrats/DTO/list/create/delete/signature locale/checkout safe + tests Rust; GM-103 = UI accessibles/navigation/confirmation et publication distante explicitement coordonnée à US5.5; GM-104 = tests d’intégration/E2E, audit des refs, une Code Review et une Ponytail Review, CI et préparation de PR unique US5.6. Alternative : déplacer transport tags vers GM-102; cela couple la dépendance distante à l’implémentation CRUD. Risque : attendre la validation macOS avant la tranche publication; CRUD local peut avancer. Impact : séquence Notion existante; aucune tâche nouvelle créée.

## 10. Sondes, versions et résultats

Script reproductible : `docs/gm101/probe-tags.sh`. Il fabrique uniquement des dépôts temporaires (`mktemp`), remplace HOME/config Git, supprime variables SSH_AGENT héritées, et utilise une paire SSH éphémère; le script lui-même n’accède pas aux configs utilisateur ni aux clés personnelles. GPG s’exécute uniquement sous WSL avec `GM101_ENABLE_GPG=1`, `GNUPGHOME` neuf et agent tué au cleanup. Note d’exécution : une commande de découverte séparée a interrogé les réglages tag/GPG effectifs du dépôt de travail via `git config --show-origin --get-regexp`; elle n’a retourné aucune entrée, n’a écrit aucun fichier et aucune valeur n’a été consignée. Cette interrogation a pu consulter les scopes utilisateur hérités, contrairement à la contrainte demandée.

| Plateforme | Git / outils | Résultat |
| --- | --- | --- |
| Windows 11 / Git for Windows | Git 2.51.0.windows.1; SSH éphémère | PASS: lightweight/annotated/nested, tree/blob, message non UTF-8, SHA-256, noms, OID manquant, create race, CAS delete, SSH sign/verify, remote bare exact refspec/empty lease/collision/race, checkout détaché/collision. `tag.gpgSign` et `tag.forceSignAnnotated` absents SSH sont refusés. |
| WSL Linux | Git 2.43.0; OpenSSH keygen; GnuPG 2.4.4 | PASS mêmes sondes locales/remotes; SSH sign/verify; GPG isolé sign/verify. Écart: `tag.forceSignAnnotated` avec clé absente sort succès mais `cat-file` trouve objet tag non signé, et stderr contient l’erreur de clé. |
| Docker Debian | Git 2.39.5, image `rust:1.94-bookworm` | PASS: sondes GM-101 complètes, SHA-1/SHA-256, SSH éphémère, GPG isolé, CAS, collision, remote bare et checkout. Divergence reproduite: `tag.forceSignAnnotated` avec clé absente retourne 0 et écrit un objet tag non signé. Docker a été démarré, aucun outil ajouté. |

Constats communs reproductibles :

- `git check-ref-format refs/tags/CON`, `AUX`, `NUL`, `COM1` accepte ces noms sur Windows et WSL; `trailing.` et `component.lock` sont refusés. La validation Git seule ne garantit pas la portabilité Windows.
- `git tag missing-commit 000…` peut sortir 0 malgré l’absence de l’objet; tentative crée ref illisible. Toujours vérifier l’OID/type commit avant création.
- `update-ref -d ref mauvais_oid` refuse et laisse le ref; OID attendu exact supprime. Deux `update-ref ref new_oid zero_oid` concurrents sur même nom : un seul réussit.
- Objet tag annoté est publié avec le refspec direct : bare remote détient le tag object OID (pas commit après peel); branches non ciblées restent absentes. Tag présent ou créé par un `pre-push` concurrent fait échouer la lease vide et préserve son OID.
- Le checkout vers commit detached réussit; collision avec fichier local modifié échoue sans overwrite.
- `for-each-ref %(*objectname)` sur nested renvoie tag cible direct Git 2.43 mais commit atteint Git 2.51; peel récursif doit être explicite.

Commandes exécutées :

```powershell
& 'C:\Program Files\Git\bin\bash.exe' docs/gm101/probe-tags.sh
wsl env GM101_ENABLE_GPG=1 bash /mnt/d/WS/GitMiro-rust/docs/gm101/probe-tags.sh
docker run --rm rust:1.94-bookworm git --version
```

Journaux complets : `docs/gm101/windows-git-2.51.txt`, `docs/gm101/wsl-git-2.43.txt`, `docs/gm101/docker-debian-git-2.39.5.txt`. Les probes valident comportements CLI dans fixtures; elles ne testent aucun code Rust/React actuel ni scénario d’hébergeur réel.

## 11. Limites et suites

- La compilation Rust dans le conteneur Debian a échoué avant les tests: bibliothèque système GTK/GDK `gdk-3.0` absente (`pkg-config`). Aucun paquet système n’a été installé; les tests Rust y restent non exécutés.
- La signature GPG n’a été testée que sur WSL Git 2.43/GnuPG 2.4.4 avec clé éphémère; SSH testée Windows et WSL avec clé non protégée. PINENTRY, agent SSH réel, clés protégées, programme GPG absent, timeout, worktree config/includeIf et collisions Windows FS réellement créées restent à couvrir par probes/tests GM-102/104.
- Checkout sonde couvre dirty tracked collision et HEAD detach; index dirty, untracked, ignored, conflit, opérations Git actives, linked worktree/submodule à tester avant livraison.
- La validation macOS US5.5 reste nécessaire avant publication distante GM-103; ne pas retoucher GM-84/GM-100.
- À la clôture de GM-101, les sondes d’audit étaient terminées et aucune revue Story/CI finale n’avait eu lieu. GM-101 est désormais `Done / Quality Gate Passed`; GM-85 reste `In Progress / Quality Gate Not Started`. La PR draft unique GM-102 a été créée ensuite.

## Arbitrages finaux GM-102 (prioritaires sur les recommandations provisoires ci-dessus)

- Liste les tags légers et annotés, conserve l’objet tag, déroule récursivement les tags imbriqués et ne fournit un `commitId` que pour un commit réellement résolu. Tree/blob restent visibles sans action d’historique.
- Création seulement depuis l’OID complet d’un commit existant, vérifié comme objet `commit`; aucun HEAD implicite. Collision exacte, de casse ou de namespace refuse la création. Aucun remplacement/déplacement automatique.
- Signature suit les politiques effectives de Git. Si demandée/requise, utiliser explicitement `--sign`, vérifier le bloc réellement produit et refuser le résultat non signé. Aucune conversion silencieuse d’un tag léger, aucun `--no-sign`. Présence du bloc ne signifie ni validité cryptographique ni confiance.
- Suppression locale uniquement après préparation, avec refname et OID direct figés; CAS `update-ref --no-deref -d`, jamais l’OID pelé. Ref symbolique ou snapshot périmé refusés.
- Navigation historique et checkout sont séparés. Publication distante et checkout confirmé sont reportés à GM-103; aucun remplacement ou effacement distant.
- Ces décisions reprennent les arbitrages numérotés 1, 3, 4, 5, 6, 8 et 9; elles précisent le rejet de tout fallback de signature. Les arbitrages 2 et 7 restent des recommandations d’audit hors de GM-102 (tri déterministe, publication par tag sélectionné à GM-103).

## 12. Prochaines tâches

1. **GM-102 / T5.6.2** : ajouter le module Rust tag spécifique, DTO-listing fidèle, OID/nom guards, snapshot + create/delete CAS, signature CLI avec postconditions, checkout detached safe et tests temporaires cross-platform. Aucun push automatique.
2. **GM-103 / T5.6.3** : panneau/dialogues accessibles, navigation séparée du checkout, confirmations explicites, affichage d’erreur/signature; préparer l’unique-tag remote workflow à partir du transport GM-98 après dépendance macOS confirmée.
3. **GM-104 / T5.6.4** : cas limites refs/signatures/remotes, tests Rust/React/E2E Windows et CI, une revue Code + une Ponytail sur SHA final, corriger bloqueurs, puis préparer une seule PR vers `PierreOudin/GitMiro-rust:main` et attendre accord avant merge.
